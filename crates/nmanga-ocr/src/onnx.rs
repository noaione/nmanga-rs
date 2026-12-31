//! A small ONNX reader and CPU evaluator, for the operators that the OCR models use.
//!
//! The model is read straight from the protobuf bytes. Everything that is not known is refused
//! before a single node runs, so a model that runs does not stop half way on an operator that is
//! missing.

use std::collections::HashMap;

use rayon::prelude::*;

use crate::gemm::{gemm_columns_into, gemm_into};

/// Why an ONNX model could not be read or run.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum OnnxError {
    #[error("the ONNX file ends before it should")]
    Truncated,
    #[error("invalid protobuf wire type {0}")]
    BadWire(u8),
    #[error("invalid protobuf key")]
    BadKey,
    #[error("invalid protobuf varint")]
    BadVarint,
    #[error("unknown tensor type {data_type} of tensor {name:?}")]
    TensorType { name: String, data_type: i32 },
    #[error("tensor {name:?} has {found} bytes, expected {expected}")]
    TensorSize {
        name: String,
        expected: usize,
        found: usize,
    },
    #[error("tensor {name:?} has wrong dimensions")]
    TensorDims { name: String },
    #[error("tensor {name:?} uses external data, which is not supported")]
    ExternalData { name: String },
    #[error("unknown attribute type {attr_type} of attribute {attribute:?} on {op} {node:?}")]
    AttributeType {
        op: String,
        node: String,
        attribute: String,
        attr_type: i32,
    },
    #[error("unknown operator {op:?} in node {node:?}")]
    Operator { op: String, node: String },
    #[error("unknown attribute {attribute:?} on {op} {node:?}")]
    Attribute {
        op: String,
        node: String,
        attribute: String,
    },
    #[error("unsupported value {value:?} of attribute {attribute:?} on {op} {node:?}")]
    AttributeValue {
        op: String,
        node: String,
        attribute: String,
        value: String,
    },
    #[error("cannot run {op} {node:?}: {message}")]
    Run {
        op: String,
        node: String,
        message: String,
    },
    #[error("the model has no input {0:?}")]
    Input(String),
    #[error("the model has no output")]
    NoOutput,
}

#[derive(Debug, Clone)]
pub enum Attribute {
    Int(i64),
    Float(f32),
    String(String),
    Ints(Vec<i64>),
}

#[derive(Debug, Clone)]
pub struct Node {
    pub name: String,
    pub op: String,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub attrs: HashMap<String, Attribute>,
}

#[derive(Debug, Clone)]
pub struct FloatTensor {
    pub shape: Vec<usize>,
    pub data: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct IntTensor {
    pub shape: Vec<usize>,
    pub data: Vec<i64>,
}

#[derive(Debug, Clone)]
pub enum Value {
    Float(FloatTensor),
    Int(IntTensor),
}

impl Value {
    pub fn shape(&self) -> &[usize] {
        match self {
            Self::Float(tensor) => &tensor.shape,
            Self::Int(tensor) => &tensor.shape,
        }
    }

    fn float(&self) -> Option<&FloatTensor> {
        match self {
            Self::Float(tensor) => Some(tensor),
            Self::Int(_) => None,
        }
    }

    fn int(&self) -> Option<&IntTensor> {
        match self {
            Self::Int(tensor) => Some(tensor),
            Self::Float(_) => None,
        }
    }
}

/// A parsed ONNX model.
#[derive(Debug, Clone)]
pub struct Model {
    nodes: Vec<Node>,
    initializers: HashMap<String, Value>,
    inputs: Vec<String>,
    outputs: Vec<String>,
    /// The last dimension of the first output, when the model writes it down.
    output_classes: Option<i64>,
}

const OPS: [&str; 28] = [
    "Add",
    "AveragePool",
    "BatchNormalization",
    "Concat",
    "Conv",
    "ConvTranspose",
    "Div",
    "Erf",
    "GlobalAveragePool",
    "HardSigmoid",
    "Identity",
    "MatMul",
    "MaxPool",
    "Mul",
    "Pow",
    "ReduceMean",
    "Relu",
    "Reshape",
    "Resize",
    "Shape",
    "Sigmoid",
    "Slice",
    "Softmax",
    "Sqrt",
    "Squeeze",
    "Sub",
    "Transpose",
    "Unsqueeze",
];

impl Model {
    /// Reads a model, and checks that every operator, attribute and tensor type in it is known.
    pub fn load(bytes: &[u8]) -> Result<Self, OnnxError> {
        let mut model = parse_model(bytes)?;
        model.check()?;
        model.simplify();
        Ok(model)
    }

    /// Copies names through the Identity nodes, and leaves those nodes out.
    fn simplify(&mut self) {
        let mut rename: HashMap<String, String> = HashMap::new();
        let resolve = |name: &str, rename: &HashMap<String, String>| -> String {
            let mut name = name.to_owned();
            let mut steps = 0;
            while let Some(next) = rename.get(&name) {
                name = next.clone();
                steps += 1;
                if steps > 64 {
                    break;
                }
            }
            name
        };
        let mut nodes = Vec::with_capacity(self.nodes.len());
        for mut node in std::mem::take(&mut self.nodes) {
            if node.op == "Identity"
                && node.outputs.len() == 1
                && node.inputs.len() == 1
                && !node.inputs[0].is_empty()
            {
                let source = resolve(&node.inputs[0], &rename);
                rename.insert(node.outputs[0].clone(), source);
                continue;
            }
            for input in &mut node.inputs {
                if !input.is_empty() {
                    *input = resolve(input, &rename);
                }
            }
            nodes.push(node);
        }
        for output in &mut self.outputs {
            *output = resolve(output, &rename);
        }
        fuse_gelu(&mut nodes, &self.initializers);
        fuse_linear_softmax(&mut nodes, &self.initializers);
        fuse_conv_bias(&mut nodes, &self.initializers);
        self.nodes = nodes;
    }

    /// The last dimension of the first output, when the model writes it down.
    pub fn output_last_dim(&self) -> Option<i64> {
        self.output_classes
    }

    fn check(&self) -> Result<(), OnnxError> {
        for node in &self.nodes {
            if !OPS.contains(&node.op.as_str()) {
                return Err(OnnxError::Operator {
                    op: node.op.clone(),
                    node: node.name.clone(),
                });
            }
            let allowed: &[&str] = match node.op.as_str() {
                "Conv" | "ConvTranspose" => &[
                    "auto_pad",
                    "dilations",
                    "group",
                    "kernel_shape",
                    "pads",
                    "strides",
                ],
                "MaxPool" => &["auto_pad", "ceil_mode", "kernel_shape", "pads", "strides"],
                "AveragePool" => &[
                    "auto_pad",
                    "ceil_mode",
                    "count_include_pad",
                    "kernel_shape",
                    "pads",
                    "strides",
                ],
                "BatchNormalization" => &["epsilon", "momentum"],
                "HardSigmoid" => &["alpha", "beta"],
                "ReduceMean" => &["axes", "keepdims"],
                "Resize" => &["coordinate_transformation_mode", "mode", "nearest_mode"],
                "Softmax" => &["axis"],
                "Concat" => &["axis"],
                "Transpose" => &["perm"],
                "Squeeze" | "Unsqueeze" => &["axes"],
                "Reshape" => &["allowzero"],
                _ => &[],
            };
            for attr in node.attrs.keys() {
                if !allowed.contains(&attr.as_str()) {
                    return Err(OnnxError::Attribute {
                        op: node.op.clone(),
                        node: node.name.clone(),
                        attribute: attr.clone(),
                    });
                }
            }
            for attr in node.attrs.values() {
                match attr {
                    Attribute::Int(_)
                    | Attribute::Float(_)
                    | Attribute::String(_)
                    | Attribute::Ints(_) => {}
                }
            }
        }
        for (name, value) in &self.initializers {
            match value {
                Value::Float(tensor)
                    if tensor.data.len() != shape_count(&tensor.shape).unwrap_or(0) =>
                {
                    return Err(OnnxError::TensorDims { name: name.clone() });
                }
                Value::Int(tensor)
                    if tensor.data.len() != shape_count(&tensor.shape).unwrap_or(0) =>
                {
                    return Err(OnnxError::TensorDims { name: name.clone() });
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Runs the model with its single input.
    pub fn run(&self, input: Value) -> Result<Value, OnnxError> {
        let name = self
            .inputs
            .first()
            .ok_or_else(|| OnnxError::Input(String::new()))?
            .clone();
        let mut values: HashMap<&str, Value> = HashMap::new();
        values.insert(&name, input);
        let mut last_use: HashMap<&str, usize> = HashMap::new();
        for (at, node) in self.nodes.iter().enumerate() {
            for input in &node.inputs {
                if !input.is_empty() {
                    last_use.insert(input.as_str(), at);
                }
            }
        }
        for (at, node) in self.nodes.iter().enumerate() {
            let in_place = node.outputs.len() == 1
                && node.inputs.len() == 1
                && !node.inputs[0].is_empty()
                && node.inputs[0] != node.outputs[0]
                && last_use.get(node.inputs[0].as_str()) == Some(&at)
                && !self.outputs.iter().any(|output| output == &node.inputs[0])
                && matches!(
                    node.op.as_str(),
                    "Relu" | "Sigmoid" | "Erf" | "Sqrt" | "HardSigmoid" | "Softmax"
                )
                && values
                    .get(node.inputs[0].as_str())
                    .is_some_and(|value| matches!(value, Value::Float(_)));
            let outputs = if in_place {
                let mut value = values
                    .remove(node.inputs[0].as_str())
                    .expect("checked that the input is a value");
                apply_in_place(node, &mut value)?;
                vec![value]
            } else {
                let inputs: Vec<Option<&Value>> = node
                    .inputs
                    .iter()
                    .map(|name| {
                        if name.is_empty() {
                            None
                        } else {
                            values
                                .get(name.as_str())
                                .or_else(|| self.initializers.get(name))
                        }
                    })
                    .collect();
                eval(node, &inputs)?
            };
            for (name, value) in node.outputs.iter().zip(outputs) {
                values.insert(name.as_str(), value);
            }
            for input in &node.inputs {
                if input.is_empty() {
                    continue;
                }
                if last_use.get(input.as_str()) == Some(&at)
                    && !self.outputs.iter().any(|output| output == input)
                {
                    values.remove(input.as_str());
                }
            }
        }
        let output = self.outputs.first().ok_or(OnnxError::NoOutput)?;
        values
            .remove(output.as_str())
            .or_else(|| self.initializers.get(output).cloned())
            .ok_or_else(|| OnnxError::Input(output.clone()))
    }
}

/// Turns the five nodes of a GELU into one, so that its tensor is read and written once.
fn fuse_gelu(nodes: &mut Vec<Node>, initializers: &HashMap<String, Value>) {
    let scalar = |name: &str| -> Option<f32> {
        match initializers.get(name)? {
            Value::Float(tensor) if tensor.data.len() == 1 => Some(tensor.data[0]),
            _ => None,
        }
    };
    let mut fused = Vec::with_capacity(nodes.len());
    let mut at = 0;
    while at < nodes.len() {
        if at + 4 < nodes.len()
            && nodes[at].op == "Div"
            && nodes[at + 1].op == "Erf"
            && nodes[at + 2].op == "Add"
            && nodes[at + 3].op == "Mul"
            && nodes[at + 4].op == "Mul"
        {
            let div = &nodes[at];
            let erf = &nodes[at + 1];
            let add = &nodes[at + 2];
            let first = &nodes[at + 3];
            let last = &nodes[at + 4];
            if div.inputs.len() == 2
                && div.outputs.len() == 1
                && erf.inputs.len() == 1
                && erf.inputs[0] == div.outputs[0]
                && erf.outputs.len() == 1
                && add.inputs.len() == 2
                && add.outputs.len() == 1
                && first.inputs.len() == 2
                && first.outputs.len() == 1
                && first.inputs[0] != first.inputs[1]
                && last.inputs.len() == 2
                && last.outputs.len() == 1
            {
                let add_constant = if add.inputs[0] == erf.outputs[0] {
                    Some(add.inputs[1].clone())
                } else if add.inputs[1] == erf.outputs[0] {
                    Some(add.inputs[0].clone())
                } else {
                    None
                };
                let first_add = first.inputs.iter().any(|name| name == &add.outputs[0]);
                let first_x = first.inputs.iter().any(|name| name == &div.inputs[0]);
                let last_constant = if last.inputs[0] == first.outputs[0] {
                    Some(last.inputs[1].clone())
                } else if last.inputs[1] == first.outputs[0] {
                    Some(last.inputs[0].clone())
                } else {
                    None
                };
                if let (Some(c2_name), true, true, Some(c3_name)) =
                    (add_constant, first_add, first_x, last_constant)
                    && scalar(&div.inputs[1]).is_some()
                    && scalar(&c2_name).is_some()
                    && scalar(&c3_name).is_some()
                {
                    fused.push(Node {
                        name: format!("{}.gelu", last.name),
                        op: "Gelu".to_owned(),
                        inputs: vec![
                            div.inputs[0].clone(),
                            div.inputs[1].clone(),
                            c2_name,
                            c3_name,
                        ],
                        outputs: last.outputs.clone(),
                        attrs: HashMap::new(),
                    });
                    at += 5;
                    continue;
                }
            }
        }
        fused.push(nodes[at].clone());
        at += 1;
    }
    *nodes = fused;
}

/// Turns the last Linear (MatMul), bias Add and Softmax into one pass, so that the very wide class
/// rows are never copied between three nodes.
fn fuse_linear_softmax(nodes: &mut Vec<Node>, initializers: &HashMap<String, Value>) {
    let mut fused = Vec::with_capacity(nodes.len());
    let mut at = 0;
    while at < nodes.len() {
        if at + 2 < nodes.len()
            && nodes[at].op == "MatMul"
            && nodes[at + 1].op == "Add"
            && nodes[at + 2].op == "Softmax"
        {
            let matmul = &nodes[at];
            let add = &nodes[at + 1];
            let softmax = &nodes[at + 2];
            let classes = match initializers.get(&matmul.inputs[1]) {
                Some(Value::Float(tensor)) if tensor.shape.len() == 2 => tensor.shape[1],
                _ => 0,
            };
            if classes == 0
                || matmul.inputs.len() != 2
                || matmul.outputs.len() != 1
                || add.inputs.len() != 2
                || add.outputs.len() != 1
                || softmax.inputs.len() != 1
                || softmax.outputs.len() != 1
                || add.inputs[0] != matmul.outputs[0]
                || softmax.inputs[0] != add.outputs[0]
            {
                fused.push(nodes[at].clone());
                at += 1;
                continue;
            }
            let bias = add.inputs[1].clone();
            let is_bias = matches!(initializers.get(&bias), Some(Value::Float(tensor)) if tensor.data.len() == classes);
            let axis_ok = match softmax.attrs.get("axis") {
                None => true,
                Some(Attribute::Int(axis)) => *axis == -1 || *axis == 2,
                _ => false,
            };
            if is_bias && axis_ok {
                fused.push(Node {
                    name: format!("{}.softmax", softmax.name),
                    op: "LinearSoftmax".to_owned(),
                    inputs: vec![matmul.inputs[0].clone(), matmul.inputs[1].clone(), bias],
                    outputs: softmax.outputs.clone(),
                    attrs: HashMap::new(),
                });
                at += 3;
                continue;
            }
        }
        fused.push(nodes[at].clone());
        at += 1;
    }
    *nodes = fused;
}

/// Puts a bias that follows a convolution into its own bias input, so that the output is not
/// written and read once more.
fn fuse_conv_bias(nodes: &mut Vec<Node>, initializers: &HashMap<String, Value>) {
    let channels = |node: &Node| -> Option<usize> {
        let Some(Value::Float(weight)) = initializers.get(&node.inputs[1]) else {
            return None;
        };
        match node.op.as_str() {
            "Conv" if node.inputs.len() == 2 => weight.shape.first().copied(),
            "ConvTranspose" if node.inputs.len() == 2 => {
                let group = match node.attrs.get("group") {
                    None => 1,
                    Some(Attribute::Int(group)) if *group > 0 => *group as usize,
                    _ => return None,
                };
                weight.shape.get(1).map(|out| out * group)
            }
            _ => None,
        }
    };
    let mut fused = Vec::with_capacity(nodes.len());
    let mut at = 0;
    while at < nodes.len() {
        if at + 1 < nodes.len()
            && matches!(nodes[at].op.as_str(), "Conv" | "ConvTranspose")
            && nodes[at + 1].op == "Add"
            && nodes[at].outputs.len() == 1
            && nodes[at + 1].inputs.len() == 2
            && nodes[at + 1].outputs.len() == 1
            && let Some(expected) = channels(&nodes[at])
        {
            let conv = &nodes[at];
            let add = &nodes[at + 1];
            let bias = if add.inputs[0] == conv.outputs[0] {
                Some(add.inputs[1].clone())
            } else if add.inputs[1] == conv.outputs[0] {
                Some(add.inputs[0].clone())
            } else {
                None
            };
            if let Some(bias) = bias
                && let Some(Value::Float(tensor)) = initializers.get(&bias)
                && tensor.data.len() == expected
            {
                let mut out = conv.clone();
                out.inputs.push(bias);
                out.outputs = add.outputs.clone();
                fused.push(out);
                at += 2;
                continue;
            }
        }
        fused.push(nodes[at].clone());
        at += 1;
    }
    *nodes = fused;
}

fn shape_count(shape: &[usize]) -> Option<usize> {
    shape
        .iter()
        .try_fold(1usize, |all, dim| all.checked_mul(*dim))
}

struct Proto<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Proto<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    fn done(&self) -> bool {
        self.at >= self.data.len()
    }

    fn varint(&mut self) -> Result<u64, OnnxError> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = *self.data.get(self.at).ok_or(OnnxError::Truncated)?;
            self.at += 1;
            value |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
            if shift == 63 {
                return Err(OnnxError::BadVarint);
            }
        }
        Err(OnnxError::BadVarint)
    }

    fn key(&mut self) -> Result<(u32, u8), OnnxError> {
        let key = self.varint()?;
        let field = u32::try_from(key >> 3).map_err(|_| OnnxError::BadKey)?;
        if field == 0 {
            return Err(OnnxError::BadKey);
        }
        Ok((field, (key & 7) as u8))
    }

    fn bytes(&mut self) -> Result<&'a [u8], OnnxError> {
        let length = self.varint()?;
        let length = usize::try_from(length).map_err(|_| OnnxError::Truncated)?;
        let end = self.at.checked_add(length).ok_or(OnnxError::Truncated)?;
        if end > self.data.len() {
            return Err(OnnxError::Truncated);
        }
        let bytes = &self.data[self.at..end];
        self.at = end;
        Ok(bytes)
    }

    fn fixed32(&mut self) -> Result<u32, OnnxError> {
        let end = self.at.checked_add(4).ok_or(OnnxError::Truncated)?;
        if end > self.data.len() {
            return Err(OnnxError::Truncated);
        }
        let value = u32::from_le_bytes(self.data[self.at..end].try_into().expect("four bytes"));
        self.at = end;
        Ok(value)
    }

    fn fixed64(&mut self) -> Result<u64, OnnxError> {
        let end = self.at.checked_add(8).ok_or(OnnxError::Truncated)?;
        if end > self.data.len() {
            return Err(OnnxError::Truncated);
        }
        let value = u64::from_le_bytes(self.data[self.at..end].try_into().expect("eight bytes"));
        self.at = end;
        Ok(value)
    }

    fn skip(&mut self, wire: u8) -> Result<(), OnnxError> {
        match wire {
            0 => {
                self.varint()?;
            }
            1 => {
                self.fixed64()?;
            }
            2 => {
                self.bytes()?;
            }
            5 => {
                self.fixed32()?;
            }
            other => return Err(OnnxError::BadWire(other)),
        }
        Ok(())
    }

    fn string(&mut self) -> Result<String, OnnxError> {
        let bytes = self.bytes()?;
        String::from_utf8(bytes.to_vec()).map_err(|_| OnnxError::BadKey)
    }
}

fn parse_model(data: &[u8]) -> Result<Model, OnnxError> {
    let mut proto = Proto::new(data);
    let mut graph = None;
    while !proto.done() {
        let (field, wire) = proto.key()?;
        match (field, wire) {
            (7, 2) => graph = Some(parse_graph(proto.bytes()?)?),
            _ => proto.skip(wire)?,
        }
    }
    let graph = graph.ok_or(OnnxError::Truncated)?;
    Ok(graph)
}

struct Graph {
    nodes: Vec<Node>,
    initializers: HashMap<String, Value>,
    inputs: Vec<String>,
    outputs: Vec<String>,
    output_classes: Option<i64>,
}

impl From<Graph> for Model {
    fn from(graph: Graph) -> Self {
        Self {
            nodes: graph.nodes,
            initializers: graph.initializers,
            inputs: graph.inputs,
            outputs: graph.outputs,
            output_classes: graph.output_classes,
        }
    }
}

fn parse_graph(data: &[u8]) -> Result<Model, OnnxError> {
    let mut proto = Proto::new(data);
    let mut nodes = Vec::new();
    let mut initializers = HashMap::new();
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    let mut output_classes = None;
    while !proto.done() {
        let (field, wire) = proto.key()?;
        match (field, wire) {
            (1, 2) => nodes.push(parse_node(proto.bytes()?)?),
            (5, 2) => {
                let (name, value) = parse_tensor(proto.bytes()?)?;
                initializers.insert(name, value);
            }
            (11, 2) => inputs.push(parse_value_info(proto.bytes()?)?.0),
            (12, 2) => {
                let (name, last_dim) = parse_value_info(proto.bytes()?)?;
                if outputs.is_empty() {
                    output_classes = last_dim;
                }
                outputs.push(name);
            }
            _ => proto.skip(wire)?,
        }
    }
    Ok(Model::from(Graph {
        nodes,
        initializers,
        inputs,
        outputs,
        output_classes,
    }))
}

fn parse_value_info(data: &[u8]) -> Result<(String, Option<i64>), OnnxError> {
    let mut proto = Proto::new(data);
    let mut name = String::new();
    let mut last_dim = None;
    while !proto.done() {
        let (field, wire) = proto.key()?;
        match (field, wire) {
            (1, 2) => name = proto.string()?,
            (2, 2) => last_dim = parse_type_shape(proto.bytes()?)?,
            _ => proto.skip(wire)?,
        }
    }
    Ok((name, last_dim))
}

fn parse_type_shape(data: &[u8]) -> Result<Option<i64>, OnnxError> {
    let mut proto = Proto::new(data);
    let mut last_dim = None;
    while !proto.done() {
        let (field, wire) = proto.key()?;
        match (field, wire) {
            (1, 2) => last_dim = parse_tensor_type_shape(proto.bytes()?)?,
            _ => proto.skip(wire)?,
        }
    }
    Ok(last_dim)
}

fn parse_tensor_type_shape(data: &[u8]) -> Result<Option<i64>, OnnxError> {
    let mut proto = Proto::new(data);
    let mut last_dim = None;
    while !proto.done() {
        let (field, wire) = proto.key()?;
        match (field, wire) {
            (2, 2) => last_dim = parse_tensor_shape(proto.bytes()?)?,
            _ => proto.skip(wire)?,
        }
    }
    Ok(last_dim)
}

fn parse_tensor_shape(data: &[u8]) -> Result<Option<i64>, OnnxError> {
    let mut proto = Proto::new(data);
    let mut last_dim = None;
    while !proto.done() {
        let (field, wire) = proto.key()?;
        match (field, wire) {
            (1, 2) => last_dim = parse_dimension(proto.bytes()?)?,
            _ => proto.skip(wire)?,
        }
    }
    Ok(last_dim)
}

fn parse_dimension(data: &[u8]) -> Result<Option<i64>, OnnxError> {
    let mut proto = Proto::new(data);
    let mut value = None;
    while !proto.done() {
        let (field, wire) = proto.key()?;
        match (field, wire) {
            (1, 0) => value = Some(proto.varint()? as i64),
            _ => proto.skip(wire)?,
        }
    }
    Ok(value)
}

fn parse_node(data: &[u8]) -> Result<Node, OnnxError> {
    let mut proto = Proto::new(data);
    let mut node = Node {
        name: String::new(),
        op: String::new(),
        inputs: Vec::new(),
        outputs: Vec::new(),
        attrs: HashMap::new(),
    };
    let mut raw_attrs = Vec::new();
    while !proto.done() {
        let (field, wire) = proto.key()?;
        match (field, wire) {
            (1, 2) => node.inputs.push(proto.string()?),
            (2, 2) => node.outputs.push(proto.string()?),
            (3, 2) => node.name = proto.string()?,
            (4, 2) => node.op = proto.string()?,
            (5, 2) => raw_attrs.push(proto.bytes()?.to_vec()),
            _ => proto.skip(wire)?,
        }
    }
    for raw in raw_attrs {
        let (name, attr) = parse_attribute(&raw).map_err(|error| match error {
            OnnxError::AttributeType {
                attribute,
                attr_type,
                ..
            } => OnnxError::AttributeType {
                op: node.op.clone(),
                node: node.name.clone(),
                attribute,
                attr_type,
            },
            other => other,
        })?;
        node.attrs.insert(name, attr);
    }
    Ok(node)
}

fn parse_attribute(data: &[u8]) -> Result<(String, Attribute), OnnxError> {
    let mut proto = Proto::new(data);
    let mut name = String::new();
    let mut attr_type = None;
    let mut float = None;
    let mut int = None;
    let mut string = None;
    let mut ints = Vec::new();
    while !proto.done() {
        let (field, wire) = proto.key()?;
        match (field, wire) {
            (1, 2) => name = proto.string()?,
            (2, 5) => float = Some(f32::from_bits(proto.fixed32()?)),
            (3, 0) => int = Some(proto.varint()? as i64),
            (4, 2) => string = Some(String::from_utf8_lossy(proto.bytes()?).into_owned()),
            (8, 2) => {
                let mut packed = Proto::new(proto.bytes()?);
                while !packed.done() {
                    ints.push(packed.varint()? as i64);
                }
            }
            (8, 0) => ints.push(proto.varint()? as i64),
            (9, 2) => {
                proto.bytes()?;
            }
            (20, 0) => attr_type = Some(proto.varint()? as i32),
            _ => proto.skip(wire)?,
        }
    }
    let attr_type = attr_type.unwrap_or(0);
    let attr = match attr_type {
        1 => Attribute::Float(float.unwrap_or(0.0)),
        2 => Attribute::Int(int.unwrap_or(0)),
        3 => Attribute::String(string.unwrap_or_default()),
        7 => Attribute::Ints(ints),
        _ => {
            return Err(OnnxError::AttributeType {
                op: String::new(),
                node: String::new(),
                attribute: name,
                attr_type,
            });
        }
    };
    Ok((name, attr))
}

fn parse_tensor(data: &[u8]) -> Result<(String, Value), OnnxError> {
    let mut proto = Proto::new(data);
    let mut name = String::new();
    let mut dims = Vec::new();
    let mut data_type = None;
    let mut raw = None;
    let mut floats = Vec::new();
    let mut ints = Vec::new();
    let mut external = false;
    let mut location = 0i64;
    while !proto.done() {
        let (field, wire) = proto.key()?;
        match (field, wire) {
            (1, 0) => dims.push(proto.varint()? as usize),
            (1, 2) => {
                let mut packed = Proto::new(proto.bytes()?);
                while !packed.done() {
                    dims.push(packed.varint()? as usize);
                }
            }
            (2, 0) => data_type = Some(proto.varint()? as i32),
            (4, 2) => {
                let bytes = proto.bytes()?;
                let (chunks, rest) = bytes.as_chunks::<4>();
                if !rest.is_empty() {
                    return Err(OnnxError::TensorSize {
                        name,
                        expected: bytes.len() - rest.len(),
                        found: bytes.len(),
                    });
                }
                for chunk in chunks {
                    floats.push(f32::from_le_bytes(*chunk));
                }
            }
            (4, 5) => floats.push(f32::from_bits(proto.fixed32()?)),
            (7, 2) => {
                let mut packed = Proto::new(proto.bytes()?);
                while !packed.done() {
                    ints.push(packed.varint()? as i64);
                }
            }
            (7, 0) => ints.push(proto.varint()? as i64),
            (8, 2) => name = proto.string()?,
            (9, 2) => raw = Some(proto.bytes()?.to_vec()),
            (13, 2) => external = true,
            (14, 0) => location = proto.varint()? as i64,
            _ => proto.skip(wire)?,
        }
    }
    if external || location != 0 {
        return Err(OnnxError::ExternalData { name });
    }
    let data_type = data_type.ok_or_else(|| OnnxError::TensorType {
        name: name.clone(),
        data_type: 0,
    })?;
    let count = dims
        .iter()
        .try_fold(1usize, |all, dim| all.checked_mul(*dim))
        .ok_or_else(|| OnnxError::TensorDims { name: name.clone() })?;
    let value = match data_type {
        1 => {
            let data = if let Some(raw) = raw {
                if raw.len() != count * 4 {
                    return Err(OnnxError::TensorSize {
                        name,
                        expected: count * 4,
                        found: raw.len(),
                    });
                }
                raw.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|chunk| f32::from_le_bytes(*chunk))
                    .collect()
            } else {
                if floats.len() != count {
                    return Err(OnnxError::TensorSize {
                        name,
                        expected: count,
                        found: floats.len(),
                    });
                }
                floats
            };
            Value::Float(FloatTensor { shape: dims, data })
        }
        7 => {
            let data = if let Some(raw) = raw {
                if raw.len() != count * 8 {
                    return Err(OnnxError::TensorSize {
                        name,
                        expected: count * 8,
                        found: raw.len(),
                    });
                }
                raw.as_chunks::<8>()
                    .0
                    .iter()
                    .map(|chunk| i64::from_le_bytes(*chunk))
                    .collect()
            } else {
                if ints.len() != count {
                    return Err(OnnxError::TensorSize {
                        name,
                        expected: count,
                        found: ints.len(),
                    });
                }
                ints
            };
            Value::Int(IntTensor { shape: dims, data })
        }
        other => {
            return Err(OnnxError::TensorType {
                name,
                data_type: other,
            });
        }
    };
    Ok((name, value))
}

fn node_error(node: &Node, message: impl Into<String>) -> OnnxError {
    OnnxError::Run {
        op: node.op.clone(),
        node: node.name.clone(),
        message: message.into(),
    }
}

fn attr_int(node: &Node, name: &str, default: i64) -> Result<i64, OnnxError> {
    match node.attrs.get(name) {
        None => Ok(default),
        Some(Attribute::Int(value)) => Ok(*value),
        Some(other) => Err(node_error(
            node,
            format!("attribute {name:?} is {other:?}, not an integer"),
        )),
    }
}

fn attr_float(node: &Node, name: &str, default: f32) -> Result<f32, OnnxError> {
    match node.attrs.get(name) {
        None => Ok(default),
        Some(Attribute::Float(value)) => Ok(*value),
        Some(other) => Err(node_error(
            node,
            format!("attribute {name:?} is {other:?}, not a float"),
        )),
    }
}

fn attr_string<'a>(node: &'a Node, name: &str, default: &'a str) -> Result<&'a str, OnnxError> {
    match node.attrs.get(name) {
        None => Ok(default),
        Some(Attribute::String(value)) => Ok(value),
        Some(other) => Err(node_error(
            node,
            format!("attribute {name:?} is {other:?}, not a string"),
        )),
    }
}

fn attr_ints(node: &Node, name: &str) -> Result<Option<Vec<i64>>, OnnxError> {
    match node.attrs.get(name) {
        None => Ok(None),
        Some(Attribute::Ints(values)) => Ok(Some(values.clone())),
        Some(other) => Err(node_error(
            node,
            format!("attribute {name:?} is {other:?}, not a list of integers"),
        )),
    }
}

fn require_input<'a>(
    node: &Node,
    inputs: &'a [Option<&'a Value>],
    at: usize,
) -> Result<&'a Value, OnnxError> {
    inputs
        .get(at)
        .copied()
        .flatten()
        .ok_or_else(|| node_error(node, format!("input {at} is missing")))
}

fn optional_input<'a>(inputs: &'a [Option<&'a Value>], at: usize) -> Option<&'a Value> {
    inputs.get(at).copied().flatten()
}

fn apply_in_place(node: &Node, value: &mut Value) -> Result<(), OnnxError> {
    let Value::Float(tensor) = value else {
        return Err(node_error(
            node,
            "an in-place operator needs a float tensor",
        ));
    };
    match node.op.as_str() {
        "Relu" => {
            for entry in &mut tensor.data {
                *entry = entry.max(0.0);
            }
        }
        "Sigmoid" => {
            for entry in &mut tensor.data {
                let x = *entry;
                *entry = if x >= 0.0 {
                    1.0 / (1.0 + fast_exp_neg(-x))
                } else {
                    let e = fast_exp_neg(x);
                    e / (1.0 + e)
                };
            }
        }
        "Erf" => {
            for entry in &mut tensor.data {
                *entry = erf_f32(*entry);
            }
        }
        "Sqrt" => {
            for entry in &mut tensor.data {
                *entry = entry.sqrt();
            }
        }
        "HardSigmoid" => {
            let alpha = attr_float(node, "alpha", 0.2)?;
            let beta = attr_float(node, "beta", 0.5)?;
            for entry in &mut tensor.data {
                *entry = (alpha * *entry + beta).clamp(0.0, 1.0);
            }
        }
        "Softmax" => {
            let shape = tensor.shape.clone();
            if shape.is_empty() {
                return Ok(());
            }
            let axis = attr_int(node, "axis", -1)?;
            let axis = if axis < 0 {
                shape.len() as i64 + axis
            } else {
                axis
            };
            let axis = usize::try_from(axis)
                .ok()
                .filter(|&axis| axis < shape.len())
                .ok_or_else(|| node_error(node, "the softmax axis is out of range"))?;
            let axis_size = shape[axis];
            let inner: usize = shape[axis + 1..].iter().product();
            if inner == 1 {
                tensor.data.par_chunks_mut(axis_size).for_each(softmax_row);
            } else {
                let outer: usize = shape[..axis].iter().product();
                for o in 0..outer {
                    let base = o * axis_size * inner;
                    for offset in 0..inner {
                        let mut max = f32::NEG_INFINITY;
                        for a in 0..axis_size {
                            max = max.max(tensor.data[base + a * inner + offset]);
                        }
                        let mut sum = 0.0;
                        for a in 0..axis_size {
                            let value = fast_exp_neg(tensor.data[base + a * inner + offset] - max);
                            tensor.data[base + a * inner + offset] = value;
                            sum += value;
                        }
                        for a in 0..axis_size {
                            tensor.data[base + a * inner + offset] /= sum;
                        }
                    }
                }
            }
        }
        _ => return Err(node_error(node, "this operator cannot work in place")),
    }
    Ok(())
}

fn eval(node: &Node, inputs: &[Option<&Value>]) -> Result<Vec<Value>, OnnxError> {
    let value = match node.op.as_str() {
        "Add" => {
            let (a, b) = (
                require_input(node, inputs, 0)?,
                require_input(node, inputs, 1)?,
            );
            binary(node, a, b, |a, b| a + b)?
        }
        "Sub" => {
            let (a, b) = (
                require_input(node, inputs, 0)?,
                require_input(node, inputs, 1)?,
            );
            binary(node, a, b, |a, b| a - b)?
        }
        "Mul" => {
            let (a, b) = (
                require_input(node, inputs, 0)?,
                require_input(node, inputs, 1)?,
            );
            binary(node, a, b, |a, b| a * b)?
        }
        "Div" => {
            let (a, b) = (
                require_input(node, inputs, 0)?,
                require_input(node, inputs, 1)?,
            );
            binary(node, a, b, |a, b| a / b)?
        }
        "Pow" => {
            let (a, b) = (
                require_input(node, inputs, 0)?,
                require_input(node, inputs, 1)?,
            );
            let a = float_of(node, a)?;
            let b = float_of(node, b)?;
            if b.data.len() == 1 {
                let exponent = b.data[0];
                let shape = broadcast_shapes(node, &a.shape, &b.shape)?;
                let apply = |x: f32| match exponent {
                    2.0 => x * x,
                    3.0 => x * x * x,
                    0.5 => x.sqrt(),
                    _ => x.powf(exponent),
                };
                let data = if shape == a.shape && a.data.len() >= 65_536 {
                    a.data.par_iter().map(|&x| apply(x)).collect()
                } else if shape == a.shape {
                    a.data.iter().map(|&x| apply(x)).collect()
                } else {
                    let (_, pairs) = broadcast_float(node, a, b)?;
                    pairs.map(|(x, y)| x.powf(y)).collect()
                };
                Value::Float(FloatTensor { shape, data })
            } else {
                let (shape, pairs) = broadcast_float(node, a, b)?;
                Value::Float(FloatTensor {
                    shape,
                    data: pairs.map(|(a, b)| a.powf(b)).collect(),
                })
            }
        }
        "Sqrt" => unary_float(node, inputs, |x| x.sqrt())?,
        "Erf" => unary_float(node, inputs, erf_f32)?,
        "Relu" => unary_float(node, inputs, |x| x.max(0.0))?,
        "Sigmoid" => unary_float(node, inputs, |x| {
            if x >= 0.0 {
                1.0 / (1.0 + fast_exp_neg(-x))
            } else {
                let e = fast_exp_neg(x);
                e / (1.0 + e)
            }
        })?,
        "HardSigmoid" => {
            let alpha = attr_float(node, "alpha", 0.2)?;
            let beta = attr_float(node, "beta", 0.5)?;
            unary_float(node, inputs, |x| (alpha * x + beta).clamp(0.0, 1.0))?
        }
        "Gelu" => {
            let input = float_of(node, require_input(node, inputs, 0)?)?;
            let scalar = |at: usize| -> Result<f32, OnnxError> {
                let value = float_of(node, require_input(node, inputs, at)?)?;
                value
                    .data
                    .first()
                    .copied()
                    .ok_or_else(|| node_error(node, "a GELU constant is empty"))
            };
            let (c1, c2, c3) = (scalar(1)?, scalar(2)?, scalar(3)?);
            let scale = 1.0 / c1;
            let apply = |value: f32| c3 * value * (erf_f32(value * scale) + c2);
            let data = if input.data.len() >= 65_536 {
                input.data.par_iter().map(|&value| apply(value)).collect()
            } else {
                input.data.iter().map(|&value| apply(value)).collect()
            };
            Value::Float(FloatTensor {
                shape: input.shape.clone(),
                data,
            })
        }
        "Identity" => require_input(node, inputs, 0)?.clone(),
        "Softmax" => softmax(node, inputs)?,
        "LinearSoftmax" => {
            let a = float_of(node, require_input(node, inputs, 0)?)?;
            let weight = float_of(node, require_input(node, inputs, 1)?)?;
            let bias = float_of(node, require_input(node, inputs, 2)?)?;
            if a.shape.len() < 2 || weight.shape.len() != 2 {
                return Err(node_error(
                    node,
                    "LinearSoftmax needs a matrix and a weight matrix",
                ));
            }
            let k = *a.shape.last().unwrap_or(&1);
            let classes = weight.shape[1];
            if weight.shape[0] != k || bias.data.len() != classes {
                return Err(node_error(node, "LinearSoftmax dimensions do not match"));
            }
            let rows = a.data.len() / k;
            let mut data = vec![0f32; rows * classes];
            gemm_columns_into(rows, k, classes, &a.data, &weight.data, &mut data);
            let bias = &bias.data;
            data.par_chunks_mut(classes).for_each(|row| {
                let mut max = f32::NEG_INFINITY;
                for (value, &offset) in row.iter_mut().zip(bias) {
                    *value += offset;
                    max = max.max(*value);
                }
                let mut sum = 0.0;
                for value in row.iter_mut() {
                    *value = fast_exp_neg(*value - max);
                    sum += *value;
                }
                if sum != 0.0 {
                    for value in row.iter_mut() {
                        *value /= sum;
                    }
                }
            });
            let mut shape = a.shape.clone();
            if let Some(last) = shape.last_mut() {
                *last = classes;
            }
            Value::Float(FloatTensor { shape, data })
        }
        "Concat" => concat(node, inputs)?,
        "Transpose" => transpose(node, inputs)?,
        "Reshape" => reshape(node, inputs)?,
        "Shape" => {
            let input = require_input(node, inputs, 0)?;
            Value::Int(IntTensor {
                shape: vec![input.shape().len()],
                data: input.shape().iter().map(|&dim| dim as i64).collect(),
            })
        }
        "Slice" => slice(node, inputs)?,
        "Squeeze" => squeeze(node, inputs)?,
        "Unsqueeze" => unsqueeze(node, inputs)?,
        "ReduceMean" => reduce_mean(node, inputs)?,
        "MatMul" => matmul(node, inputs)?,
        "Conv" => conv(node, inputs)?,
        "ConvTranspose" => conv_transpose(node, inputs)?,
        "MaxPool" => pool(node, inputs, PoolKind::Max)?,
        "AveragePool" => pool(node, inputs, PoolKind::Average)?,
        "GlobalAveragePool" => global_average_pool(node, inputs)?,
        "BatchNormalization" => batch_norm(node, inputs)?,
        "Resize" => resize(node, inputs)?,
        other => {
            return Err(OnnxError::Operator {
                op: other.to_owned(),
                node: node.name.clone(),
            });
        }
    };
    Ok(vec![value])
}

fn float_of<'a>(node: &Node, value: &'a Value) -> Result<&'a FloatTensor, OnnxError> {
    value
        .float()
        .ok_or_else(|| node_error(node, "an input is not a float tensor"))
}

fn unary_float(
    node: &Node,
    inputs: &[Option<&Value>],
    f: impl Fn(f32) -> f32 + Sync,
) -> Result<Value, OnnxError> {
    let input = float_of(node, require_input(node, inputs, 0)?)?;
    let data = if input.data.len() >= 65_536 {
        input.data.par_iter().map(|&x| f(x)).collect()
    } else {
        input.data.iter().map(|&x| f(x)).collect()
    };
    Ok(Value::Float(FloatTensor {
        shape: input.shape.clone(),
        data,
    }))
}

/// exp of a non-positive number, without calling the system math library.
fn fast_exp_neg(x: f32) -> f32 {
    if x <= -87.0 {
        return 0.0;
    }
    const LOG2_E: f32 = std::f32::consts::LOG2_E;
    const LN_2: f32 = std::f32::consts::LN_2;
    let k = (x * LOG2_E).floor() as i32;
    let r = x - k as f32 * LN_2;
    let p = 1.0
        + r * (1.0
            + r * (0.5
                + r * (1.0 / 6.0 + r * (1.0 / 24.0 + r * (1.0 / 120.0 + r * (1.0 / 720.0))))));
    let scale = f32::from_bits(((k + 127).clamp(1, 254) as u32) << 23);
    p * scale
}

fn erf_f32(x: f32) -> f32 {
    if x == 0.0 {
        return x;
    }
    let sign = x.signum();
    let x = x.abs();
    if x >= 4.0 {
        return sign;
    }
    // Abramowitz and Stegun, 7.1.26.
    let t = 1.0 / (1.0 + 0.327_591_1 * x);
    let y = 1.0
        - (((((1.061_405_4 * t - 1.453_152) * t + 1.421_413_7) * t - 0.284_496_72) * t
            + 0.254_829_6)
            * t
            * fast_exp_neg(-x * x));
    sign * y
}

fn broadcast_shapes(node: &Node, a: &[usize], b: &[usize]) -> Result<Vec<usize>, OnnxError> {
    let rank = a.len().max(b.len());
    let mut shape = vec![1; rank];
    for (at, dim) in shape.iter_mut().enumerate() {
        let da = a.len().checked_sub(rank - at).map_or(1, |index| a[index]);
        let db = b.len().checked_sub(rank - at).map_or(1, |index| b[index]);
        if da != db && da != 1 && db != 1 {
            return Err(node_error(
                node,
                format!("shapes {a:?} and {b:?} cannot be broadcast"),
            ));
        }
        *dim = da.max(db);
    }
    Ok(shape)
}

fn broadcast_strides(shape: &[usize], out: &[usize]) -> Vec<usize> {
    let before = out.len() - shape.len();
    let mut strides = vec![0usize; out.len()];
    let mut stride = 1usize;
    for at in (0..shape.len()).rev() {
        let out_at = before + at;
        strides[out_at] = if shape[at] == 1 && out[out_at] != 1 {
            0
        } else {
            stride
        };
        stride *= shape[at];
    }
    strides
}

fn broadcast_float<'a>(
    node: &Node,
    a: &'a FloatTensor,
    b: &'a FloatTensor,
) -> Result<(Vec<usize>, impl Iterator<Item = (f32, f32)> + 'a), OnnxError> {
    let shape = broadcast_shapes(node, &a.shape, &b.shape)?;
    let a_strides = broadcast_strides(&a.shape, &shape);
    let b_strides = broadcast_strides(&b.shape, &shape);
    let count = shape_count(&shape).ok_or_else(|| node_error(node, "the shape is too large"))?;
    let mut at = vec![0usize; shape.len()];
    let shape_for_iter = shape.clone();
    let pairs = (0..count).map(move |_| {
        let mut ai = 0usize;
        let mut bi = 0usize;
        for (dim, &index) in at.iter().enumerate() {
            ai += index * a_strides[dim];
            bi += index * b_strides[dim];
        }
        let pair = (a.data[ai], b.data[bi]);
        for dim in (0..at.len()).rev() {
            at[dim] += 1;
            if at[dim] < shape_for_iter[dim] {
                break;
            }
            at[dim] = 0;
        }
        pair
    });
    Ok((shape, pairs))
}

/// Where a smaller operand repeats over a larger one. Its non-singleton dimensions have to be
/// next to each other in the larger shape, which covers a bias, a layer norm and a channel gate.
fn repeat_layout(large: &[usize], small: &[usize]) -> Option<(usize, usize)> {
    if small.is_empty() || small.len() > large.len() {
        return None;
    }
    let offset = large.len() - small.len();
    let mut first = None;
    let mut last = None;
    let mut count = 0;
    for (at, &dim) in small.iter().enumerate() {
        if dim > 1 {
            let out_at = offset + at;
            first.get_or_insert(out_at);
            last = Some(out_at);
            count += 1;
        }
    }
    let (first, last) = (first?, last?);
    if last + 1 - first != count {
        return None;
    }
    for (at, &dim) in small.iter().enumerate() {
        let out_at = offset + at;
        if out_at >= first && out_at <= last {
            if dim <= 1 || large[out_at] != dim {
                return None;
            }
        } else if dim > 1 {
            return None;
        }
    }
    let block: usize = small.iter().product();
    let inner: usize = large[last + 1..].iter().product();
    Some((block, inner))
}

fn repeat_binary(
    large: &FloatTensor,
    small: &FloatTensor,
    block: usize,
    inner: usize,
    small_first: bool,
    f: &(impl Fn(f32, f32) -> f32 + Sync),
) -> Vec<f32> {
    let count = large.data.len();
    let mut data = vec![0f32; count];
    let combine = |x: f32, y: f32| if small_first { f(y, x) } else { f(x, y) };
    if inner == 1 {
        let fill = |(out, source): (&mut [f32], &[f32])| {
            for (to, (&value, &other)) in out.iter_mut().zip(source.iter().zip(&small.data)) {
                *to = combine(value, other);
            }
        };
        if count >= 32_768 {
            data.par_chunks_mut(block)
                .zip(large.data.par_chunks(block))
                .for_each(fill);
        } else {
            data.chunks_mut(block)
                .zip(large.data.chunks(block))
                .for_each(fill);
        }
    } else {
        let fill = |((at, out), source): ((usize, &mut [f32]), &[f32])| {
            let other = small.data[at % block];
            for (to, &value) in out.iter_mut().zip(source) {
                *to = combine(value, other);
            }
        };
        if count >= 32_768 {
            data.par_chunks_mut(inner)
                .enumerate()
                .zip(large.data.par_chunks(inner))
                .for_each(fill);
        } else {
            data.chunks_mut(inner)
                .enumerate()
                .zip(large.data.chunks(inner))
                .for_each(fill);
        }
    }
    data
}

fn binary(
    node: &Node,
    a: &Value,
    b: &Value,
    f: impl Fn(f32, f32) -> f32 + Sync,
) -> Result<Value, OnnxError> {
    let a_tensor = float_of(node, a)?;
    let b_tensor = float_of(node, b)?;
    let shape = broadcast_shapes(node, &a_tensor.shape, &b_tensor.shape)?;
    let count = shape_count(&shape).ok_or_else(|| node_error(node, "the shape is too large"))?;
    if a_tensor.shape == shape && b_tensor.shape == shape {
        let data = if count >= 32_768 {
            a_tensor
                .data
                .par_iter()
                .zip(&b_tensor.data)
                .map(|(&x, &y)| f(x, y))
                .collect()
        } else {
            a_tensor
                .data
                .iter()
                .zip(&b_tensor.data)
                .map(|(&x, &y)| f(x, y))
                .collect()
        };
        return Ok(Value::Float(FloatTensor { shape, data }));
    }
    let scalar =
        |tensor: &FloatTensor| tensor.data.len() == 1 && tensor.shape.iter().all(|&dim| dim <= 1);
    if scalar(a_tensor) {
        let x = a_tensor.data.first().copied().unwrap_or(0.0);
        let data = if count >= 32_768 {
            b_tensor.data.par_iter().map(|&y| f(x, y)).collect()
        } else {
            b_tensor.data.iter().map(|&y| f(x, y)).collect()
        };
        return Ok(Value::Float(FloatTensor { shape, data }));
    }
    if scalar(b_tensor) {
        let y = b_tensor.data.first().copied().unwrap_or(0.0);
        let data = if count >= 32_768 {
            a_tensor.data.par_iter().map(|&x| f(x, y)).collect()
        } else {
            a_tensor.data.iter().map(|&x| f(x, y)).collect()
        };
        return Ok(Value::Float(FloatTensor { shape, data }));
    }
    if a_tensor.shape == shape
        && let Some((block, inner)) = repeat_layout(&shape, &b_tensor.shape)
        && b_tensor.data.len() == block
    {
        let data = repeat_binary(a_tensor, b_tensor, block, inner, false, &f);
        return Ok(Value::Float(FloatTensor { shape, data }));
    }
    if b_tensor.shape == shape
        && let Some((block, inner)) = repeat_layout(&shape, &a_tensor.shape)
        && a_tensor.data.len() == block
    {
        let data = repeat_binary(b_tensor, a_tensor, block, inner, true, &f);
        return Ok(Value::Float(FloatTensor { shape, data }));
    }
    let (shape, pairs) = broadcast_float(node, a_tensor, b_tensor)?;
    let data: Vec<f32> = pairs.map(|(x, y)| f(x, y)).collect();
    Ok(Value::Float(FloatTensor { shape, data }))
}

fn softmax(node: &Node, inputs: &[Option<&Value>]) -> Result<Value, OnnxError> {
    let input = float_of(node, require_input(node, inputs, 0)?)?;
    let rank = input.shape.len();
    let axis = attr_int(node, "axis", -1)?;
    let axis = if axis < 0 { rank as i64 + axis } else { axis };
    let axis =
        usize::try_from(axis).map_err(|_| node_error(node, "the softmax axis is out of range"))?;
    if axis >= rank {
        return Err(node_error(node, "the softmax axis is out of range"));
    }
    let axis_size = input.shape[axis];
    let inner: usize = input.shape[axis + 1..].iter().product();
    let outer: usize = input.shape[..axis].iter().product();
    let mut data = input.data.clone();
    if inner == 1 && outer > 1 && data.len() >= 4096 {
        data.par_chunks_mut(axis_size).for_each(softmax_row);
    } else {
        for o in 0..outer {
            let base = o * axis_size * inner;
            for offset in 0..inner {
                let mut max = f32::NEG_INFINITY;
                for a in 0..axis_size {
                    max = max.max(data[base + a * inner + offset]);
                }
                let mut sum = 0.0;
                for a in 0..axis_size {
                    let value = (data[base + a * inner + offset] - max).exp();
                    data[base + a * inner + offset] = value;
                    sum += value;
                }
                for a in 0..axis_size {
                    data[base + a * inner + offset] /= sum;
                }
            }
        }
    }
    Ok(Value::Float(FloatTensor {
        shape: input.shape.clone(),
        data,
    }))
}

fn softmax_row(row: &mut [f32]) {
    let max = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut sum = 0.0;
    for value in row.iter_mut() {
        *value = fast_exp_neg(*value - max);
        sum += *value;
    }
    if sum != 0.0 {
        for value in row {
            *value /= sum;
        }
    }
}

fn concat(node: &Node, inputs: &[Option<&Value>]) -> Result<Value, OnnxError> {
    let first = require_input(node, inputs, 0)?;
    let is_float = matches!(first, Value::Float(_));
    let tensors: Vec<&Value> = inputs.iter().filter_map(|value| *value).collect();
    if tensors.is_empty() {
        return Err(node_error(node, "Concat has no inputs"));
    }
    let rank = tensors[0].shape().len();
    let axis = attr_int(node, "axis", 0)?;
    let axis = if axis < 0 { rank as i64 + axis } else { axis };
    let axis =
        usize::try_from(axis).map_err(|_| node_error(node, "the Concat axis is out of range"))?;
    if axis >= rank {
        return Err(node_error(node, "the Concat axis is out of range"));
    }
    let mut shape = tensors[0].shape().to_vec();
    let mut total = 0usize;
    for tensor in &tensors {
        let dims = tensor.shape();
        if dims.len() != rank {
            return Err(node_error(node, "Concat inputs have different ranks"));
        }
        if dims
            .iter()
            .zip(&shape)
            .enumerate()
            .any(|(at, (a, b))| at != axis && a != b)
        {
            return Err(node_error(node, "Concat inputs have different shapes"));
        }
        total += dims[axis];
    }
    shape[axis] = total;
    let outer: usize = shape[..axis].iter().product();
    let inner: usize = shape[axis + 1..].iter().product();
    if is_float {
        let mut data = Vec::with_capacity(shape_count(&shape).unwrap_or(0));
        for o in 0..outer {
            for tensor in &tensors {
                let tensor = float_of(node, tensor)?;
                let width = tensor.shape[axis] * inner;
                let start = o * width;
                data.extend_from_slice(&tensor.data[start..start + width]);
            }
        }
        Ok(Value::Float(FloatTensor { shape, data }))
    } else {
        let mut data = Vec::with_capacity(shape_count(&shape).unwrap_or(0));
        for o in 0..outer {
            for tensor in &tensors {
                let tensor = tensor
                    .int()
                    .ok_or_else(|| node_error(node, "Concat mixes float and integer inputs"))?;
                let width = tensor.shape[axis] * inner;
                let start = o * width;
                data.extend_from_slice(&tensor.data[start..start + width]);
            }
        }
        Ok(Value::Int(IntTensor { shape, data }))
    }
}

fn transpose(node: &Node, inputs: &[Option<&Value>]) -> Result<Value, OnnxError> {
    let input = require_input(node, inputs, 0)?;
    let rank = input.shape().len();
    let perm: Vec<usize> = match attr_ints(node, "perm")? {
        Some(values) => values
            .into_iter()
            .map(|value| {
                let at = if value < 0 {
                    rank as i64 + value
                } else {
                    value
                };
                usize::try_from(at)
                    .map_err(|_| node_error(node, "the transpose perm is out of range"))
            })
            .collect::<Result<_, _>>()?,
        None => (0..rank).rev().collect(),
    };
    if perm.len() != rank
        || perm.iter().any(|&at| at >= rank)
        || perm.iter().collect::<std::collections::HashSet<_>>().len() != rank
    {
        return Err(node_error(node, "the transpose perm is not a permutation"));
    }
    let input_shape = input.shape();
    let shape: Vec<usize> = perm.iter().map(|&at| input_shape[at]).collect();
    let count = shape_count(&shape).ok_or_else(|| node_error(node, "the shape is too large"))?;
    let mut old_strides = vec![1usize; rank];
    for at in (0..rank).rev() {
        if at + 1 < rank {
            old_strides[at] = old_strides[at + 1] * input_shape[at + 1];
        }
    }
    let new_strides: Vec<usize> = perm.iter().map(|&at| old_strides[at]).collect();
    let mut indices = vec![0usize; rank];
    let mut map = Vec::with_capacity(count);
    for _ in 0..count {
        let mut old = 0usize;
        for at in 0..rank {
            old += indices[at] * new_strides[at];
        }
        map.push(old);
        for at in (0..rank).rev() {
            indices[at] += 1;
            if indices[at] < shape[at] {
                break;
            }
            indices[at] = 0;
        }
    }
    match input {
        Value::Float(tensor) => Ok(Value::Float(FloatTensor {
            shape,
            data: map.into_iter().map(|at| tensor.data[at]).collect(),
        })),
        Value::Int(tensor) => Ok(Value::Int(IntTensor {
            shape,
            data: map.into_iter().map(|at| tensor.data[at]).collect(),
        })),
    }
}

fn int_values(node: &Node, value: &Value) -> Result<Vec<i64>, OnnxError> {
    value
        .int()
        .map(|tensor| tensor.data.clone())
        .ok_or_else(|| node_error(node, "an input is not an integer tensor"))
}

fn reshape(node: &Node, inputs: &[Option<&Value>]) -> Result<Value, OnnxError> {
    let input = require_input(node, inputs, 0)?;
    let target = require_input(node, inputs, 1)?;
    let target = int_values(node, target)?;
    let allow_zero = attr_int(node, "allowzero", 0)? != 0;
    let input_shape = input.shape();
    let mut shape = Vec::with_capacity(target.len());
    let mut unknown = None;
    let mut known_product = 1usize;
    for (at, &dim) in target.iter().enumerate() {
        match dim {
            0 if !allow_zero => {
                let copied = *input_shape.get(at).ok_or_else(|| {
                    node_error(node, "Reshape copies a dimension that is not there")
                })?;
                shape.push(copied);
                known_product = known_product
                    .checked_mul(copied)
                    .ok_or_else(|| node_error(node, "the Reshape is too large"))?;
            }
            -1 => {
                if unknown.is_some() {
                    return Err(node_error(node, "Reshape has more than one -1"));
                }
                unknown = Some(shape.len());
                shape.push(1);
            }
            dim if dim < 0 => return Err(node_error(node, "Reshape has a negative dimension")),
            dim => {
                let dim = dim as usize;
                shape.push(dim);
                known_product = known_product
                    .checked_mul(dim)
                    .ok_or_else(|| node_error(node, "the Reshape is too large"))?;
            }
        }
    }
    let input_count =
        shape_count(input_shape).ok_or_else(|| node_error(node, "the shape is too large"))?;
    if let Some(at) = unknown {
        if known_product == 0 || input_count % known_product != 0 {
            return Err(node_error(node, "Reshape cannot infer its shape"));
        }
        shape[at] = input_count / known_product;
    }
    if shape_count(&shape) != Some(input_count) {
        return Err(node_error(node, "Reshape changes the number of values"));
    }
    match input {
        Value::Float(tensor) => Ok(Value::Float(FloatTensor {
            shape,
            data: tensor.data.clone(),
        })),
        Value::Int(tensor) => Ok(Value::Int(IntTensor {
            shape,
            data: tensor.data.clone(),
        })),
    }
}

fn normalize_axis(node: &Node, axis: i64, rank: usize) -> Result<usize, OnnxError> {
    let axis = if axis < 0 { rank as i64 + axis } else { axis };
    usize::try_from(axis)
        .ok()
        .filter(|&axis| axis < rank)
        .ok_or_else(|| node_error(node, "an axis is out of range"))
}

fn slice(node: &Node, inputs: &[Option<&Value>]) -> Result<Value, OnnxError> {
    let input = require_input(node, inputs, 0)?;
    let starts = int_values(node, require_input(node, inputs, 1)?)?;
    let ends = int_values(node, require_input(node, inputs, 2)?)?;
    let axes = match optional_input(inputs, 3) {
        Some(value) => int_values(node, value)?,
        None => (0..starts.len() as i64).collect(),
    };
    let steps = match optional_input(inputs, 4) {
        Some(value) => int_values(node, value)?,
        None => vec![1; starts.len()],
    };
    if starts.len() != ends.len() || starts.len() != axes.len() || starts.len() != steps.len() {
        return Err(node_error(node, "Slice input lengths differ"));
    }
    let rank = input.shape().len();
    let shape_in = input.shape();
    let mut shape = shape_in.to_vec();
    let mut starts_at = vec![0usize; rank];
    let mut steps_at = vec![1i64; rank];
    for at in 0..starts.len() {
        let axis = normalize_axis(node, axes[at], rank)?;
        let step = steps[at];
        if step == 0 {
            return Err(node_error(node, "Slice has a step of zero"));
        }
        let dim = shape_in[axis] as i64;
        let mut start = starts[at];
        let mut end = ends[at];
        if start < 0 {
            start += dim;
        }
        if end < 0 {
            end += dim;
        }
        if step > 0 {
            start = start.clamp(0, dim);
            end = end.clamp(0, dim);
        } else {
            start = start.clamp(-1, dim - 1);
            end = end.clamp(-1, dim - 1);
        }
        let length = if step > 0 {
            if end > start {
                ((end - start + step - 1) / step) as usize
            } else {
                0
            }
        } else if start > end {
            ((start - end) / (-step)) as usize + usize::from((start - end) % (-step) != 0)
        } else {
            0
        };
        starts_at[axis] = start.max(0) as usize;
        steps_at[axis] = step;
        shape[axis] = length;
    }
    let count = shape_count(&shape).ok_or_else(|| node_error(node, "the Slice is too large"))?;
    let mut old_strides = vec![1usize; rank];
    for at in (0..rank).rev() {
        if at + 1 < rank {
            old_strides[at] = old_strides[at + 1] * shape_in[at + 1];
        }
    }
    let mut indices = vec![0usize; rank];
    let mut map = Vec::with_capacity(count);
    for _ in 0..count {
        let mut old = 0usize;
        for at in 0..rank {
            let index = starts_at[at] as i64 + indices[at] as i64 * steps_at[at];
            old += index as usize * old_strides[at];
        }
        map.push(old);
        for at in (0..rank).rev() {
            indices[at] += 1;
            if indices[at] < shape[at] {
                break;
            }
            indices[at] = 0;
        }
    }
    match input {
        Value::Float(tensor) => Ok(Value::Float(FloatTensor {
            shape,
            data: map.into_iter().map(|at| tensor.data[at]).collect(),
        })),
        Value::Int(tensor) => Ok(Value::Int(IntTensor {
            shape,
            data: map.into_iter().map(|at| tensor.data[at]).collect(),
        })),
    }
}

fn squeeze(node: &Node, inputs: &[Option<&Value>]) -> Result<Value, OnnxError> {
    let input = require_input(node, inputs, 0)?;
    let rank = input.shape().len();
    let axes = match attr_ints(node, "axes")? {
        Some(values) => Some(
            values
                .into_iter()
                .map(|value| normalize_axis(node, value, rank))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        None => match optional_input(inputs, 1) {
            Some(value) => Some(
                int_values(node, value)?
                    .into_iter()
                    .map(|value| normalize_axis(node, value, rank))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            None => None,
        },
    };
    let mut shape = Vec::new();
    for (at, &dim) in input.shape().iter().enumerate() {
        let remove = axes.as_ref().map_or(dim == 1, |axes| axes.contains(&at));
        if remove {
            if dim != 1 {
                return Err(node_error(
                    node,
                    "Squeeze removes a dimension that is not one",
                ));
            }
        } else {
            shape.push(dim);
        }
    }
    match input {
        Value::Float(tensor) => Ok(Value::Float(FloatTensor {
            shape,
            data: tensor.data.clone(),
        })),
        Value::Int(tensor) => Ok(Value::Int(IntTensor {
            shape,
            data: tensor.data.clone(),
        })),
    }
}

fn unsqueeze(node: &Node, inputs: &[Option<&Value>]) -> Result<Value, OnnxError> {
    let input = require_input(node, inputs, 0)?;
    let axes = match attr_ints(node, "axes")? {
        Some(values) => values,
        None => match optional_input(inputs, 1) {
            Some(value) => int_values(node, value)?,
            None => return Err(node_error(node, "Unsqueeze has no axes")),
        },
    };
    let out_rank = input.shape().len() + axes.len();
    let mut positions = axes
        .into_iter()
        .map(|axis| {
            let axis = if axis < 0 {
                out_rank as i64 + axis
            } else {
                axis
            };
            usize::try_from(axis)
                .ok()
                .filter(|&axis| axis < out_rank)
                .ok_or_else(|| node_error(node, "Unsqueeze axis is out of range"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    positions.sort_unstable();
    positions.dedup();
    if positions.len() + input.shape().len() != out_rank {
        return Err(node_error(node, "Unsqueeze axes repeat"));
    }
    let mut shape = Vec::with_capacity(out_rank);
    let mut old = input.shape().iter();
    for at in 0..out_rank {
        if positions.binary_search(&at).is_ok() {
            shape.push(1);
        } else if let Some(&dim) = old.next() {
            shape.push(dim);
        }
    }
    match input {
        Value::Float(tensor) => Ok(Value::Float(FloatTensor {
            shape,
            data: tensor.data.clone(),
        })),
        Value::Int(tensor) => Ok(Value::Int(IntTensor {
            shape,
            data: tensor.data.clone(),
        })),
    }
}

fn reduce_mean(node: &Node, inputs: &[Option<&Value>]) -> Result<Value, OnnxError> {
    let input = float_of(node, require_input(node, inputs, 0)?)?;
    let rank = input.shape.len();
    let mut axes = match attr_ints(node, "axes")? {
        Some(values) => values
            .into_iter()
            .map(|value| normalize_axis(node, value, rank))
            .collect::<Result<Vec<_>, _>>()?,
        None => (0..rank).collect(),
    };
    axes.sort_unstable();
    axes.dedup();
    let keepdims = attr_int(node, "keepdims", 1)? != 0;
    let mut shape = Vec::new();
    for (at, &dim) in input.shape.iter().enumerate() {
        if axes.contains(&at) {
            if keepdims {
                shape.push(1);
            }
        } else {
            shape.push(dim);
        }
    }
    let average = |chunk: &[f32]| -> f32 {
        let sum: f64 = chunk.iter().map(|&value| f64::from(value)).sum();
        (sum / chunk.len().max(1) as f64) as f32
    };
    if axes == [rank - 1] && rank > 0 {
        let width = input.shape[rank - 1];
        let data = if input.data.len() >= 32_768 {
            input.data.par_chunks(width).map(average).collect()
        } else {
            input.data.chunks(width).map(average).collect()
        };
        return Ok(Value::Float(FloatTensor { shape, data }));
    }
    if rank == 4 && axes == [2, 3] {
        let plane = input.shape[2] * input.shape[3];
        let data = if input.data.len() >= 32_768 {
            input.data.par_chunks(plane).map(average).collect()
        } else {
            input.data.chunks(plane).map(average).collect()
        };
        return Ok(Value::Float(FloatTensor { shape, data }));
    }
    if axes.is_empty() {
        return Ok(Value::Float(FloatTensor {
            shape,
            data: input.data.clone(),
        }));
    }
    let mut out_strides = vec![0usize; rank];
    let mut stride = 1usize;
    for at in (0..rank).rev() {
        if !axes.contains(&at) {
            out_strides[at] = stride;
            stride *= input.shape[at];
        }
    }
    let out_count =
        shape_count(&shape).ok_or_else(|| node_error(node, "the shape is too large"))?;
    let mut sums = vec![0f64; out_count];
    let mut counts = vec![0usize; out_count];
    let mut indices = vec![0usize; rank];
    for &value in &input.data {
        let mut out_index = 0usize;
        for at in 0..rank {
            out_index += indices[at] * out_strides[at];
        }
        sums[out_index] += f64::from(value);
        counts[out_index] += 1;
        for at in (0..rank).rev() {
            indices[at] += 1;
            if indices[at] < input.shape[at] {
                break;
            }
            indices[at] = 0;
        }
    }
    let data = sums
        .into_iter()
        .zip(counts)
        .map(|(sum, count)| (sum / count.max(1) as f64) as f32)
        .collect();
    Ok(Value::Float(FloatTensor { shape, data }))
}

fn matmul(node: &Node, inputs: &[Option<&Value>]) -> Result<Value, OnnxError> {
    let a = float_of(node, require_input(node, inputs, 0)?)?;
    let b = float_of(node, require_input(node, inputs, 1)?)?;
    if a.shape.is_empty() || b.shape.is_empty() {
        return Err(node_error(node, "MatMul needs at least one dimension"));
    }
    let a_vector = a.shape.len() == 1;
    let b_vector = b.shape.len() == 1;
    let mut a_shape = a.shape.clone();
    let mut b_shape = b.shape.clone();
    if a_vector {
        a_shape.insert(0, 1);
    }
    if b_vector {
        b_shape.push(1);
    }
    let k = *a_shape.last().unwrap_or(&1);
    let m = a_shape[a_shape.len() - 2];
    let b_k = b_shape[b_shape.len() - 2];
    let n = *b_shape.last().unwrap_or(&1);
    if k != b_k {
        return Err(node_error(node, "MatMul inner dimensions differ"));
    }
    let a_batch = &a_shape[..a_shape.len() - 2];
    let b_batch = &b_shape[..b_shape.len() - 2];
    let batch = broadcast_shapes(node, a_batch, b_batch)?;
    let a_batch_strides = broadcast_strides(a_batch, &batch);
    let b_batch_strides = broadcast_strides(b_batch, &batch);
    let b_batch_count: usize = batch.iter().product();
    let mut output_shape = batch.clone();
    if !a_vector {
        output_shape.push(m);
    }
    if !b_vector {
        output_shape.push(n);
    }
    let a_matrix = m * k;
    let b_matrix = k * n;
    let mut data = vec![0f32; b_batch_count * m * n];
    let batch_strides = {
        // The offsets of each batch in the two matrices, for each batch index.
        let mut result = Vec::with_capacity(b_batch_count);
        let mut indices = vec![0usize; batch.len()];
        for _ in 0..b_batch_count {
            let mut ai = 0usize;
            let mut bi = 0usize;
            for at in 0..batch.len() {
                ai += indices[at] * a_batch_strides[at];
                bi += indices[at] * b_batch_strides[at];
            }
            result.push((ai * a_matrix, bi * b_matrix));
            for at in (0..batch.len()).rev() {
                indices[at] += 1;
                if indices[at] < batch[at] {
                    break;
                }
                indices[at] = 0;
            }
        }
        result
    };
    let calculate = |(batch_at, out): (usize, &mut [f32])| {
        let (a_base, b_base) = batch_strides[batch_at];
        let a_matrix_data = &a.data[a_base..a_base + a_matrix];
        let b_matrix_data = &b.data[b_base..b_base + b_matrix];
        if b_batch_count > 1 {
            gemm_into(m, k, n, a_matrix_data, b_matrix_data, out);
        } else {
            gemm_columns_into(m, k, n, a_matrix_data, b_matrix_data, out);
        }
    };
    if b_batch_count > 1 {
        data.par_chunks_mut(m * n).enumerate().for_each(calculate);
    } else {
        data.chunks_mut(m * n).enumerate().for_each(calculate);
    }
    Ok(Value::Float(FloatTensor {
        shape: output_shape,
        data,
    }))
}

/// Makes the patches of a convolution into a matrix of `k` rows and `n` columns, so that the
/// convolution is a matrix product with the weights.
#[allow(clippy::too_many_arguments)]
fn im2col_row(
    input: &[f32],
    height: usize,
    width: usize,
    out_h: usize,
    out_w: usize,
    kernel_h: usize,
    kernel_w: usize,
    stride_h: usize,
    stride_w: usize,
    dilation_h: usize,
    dilation_w: usize,
    pad_top: usize,
    pad_left: usize,
    at: usize,
    row: &mut [f32],
) {
    let kx = at % kernel_w;
    let rest = at / kernel_w;
    let ky = rest % kernel_h;
    let channel = rest / kernel_h;
    let base = &input[channel * height * width..(channel + 1) * height * width];
    let y_offset = ky as isize * dilation_h as isize - pad_top as isize;
    let x_offset = kx as isize * dilation_w as isize - pad_left as isize;
    for oy in 0..out_h {
        let iy = oy as isize * stride_h as isize + y_offset;
        if iy < 0 || iy >= height as isize {
            continue;
        }
        let source_row = &base[iy as usize * width..(iy as usize + 1) * width];
        let out_row = &mut row[oy * out_w..(oy + 1) * out_w];
        if stride_w == 1 {
            let start = (-x_offset).max(0) as usize;
            let end = (width as isize - x_offset).min(out_w as isize).max(0) as usize;
            if start >= end {
                continue;
            }
            let source_start = (start as isize + x_offset) as usize;
            out_row[start..end]
                .copy_from_slice(&source_row[source_start..source_start + (end - start)]);
        } else {
            for (ox, out) in out_row.iter_mut().enumerate() {
                let ix = ox as isize * stride_w as isize + x_offset;
                if ix >= 0 && ix < width as isize {
                    *out = source_row[ix as usize];
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn im2col_into(
    input: &[f32],
    channels: usize,
    height: usize,
    width: usize,
    out_h: usize,
    out_w: usize,
    kernel_h: usize,
    kernel_w: usize,
    stride_h: usize,
    stride_w: usize,
    dilation_h: usize,
    dilation_w: usize,
    pad_top: usize,
    pad_left: usize,
    parallel: bool,
    col: &mut [f32],
) {
    let n = out_h * out_w;
    let k = channels * kernel_h * kernel_w;
    col[..k * n].fill(0.0);
    let fill = |(at, row): (usize, &mut [f32])| {
        im2col_row(
            input, height, width, out_h, out_w, kernel_h, kernel_w, stride_h, stride_w, dilation_h,
            dilation_w, pad_top, pad_left, at, row,
        );
    };
    if parallel && k * n >= 65_536 {
        col[..k * n].par_chunks_mut(n).enumerate().for_each(fill);
    } else {
        col[..k * n].chunks_mut(n).enumerate().for_each(fill);
    }
}

fn conv(node: &Node, inputs: &[Option<&Value>]) -> Result<Value, OnnxError> {
    let input = float_of(node, require_input(node, inputs, 0)?)?;
    let weight = float_of(node, require_input(node, inputs, 1)?)?;
    let bias = match optional_input(inputs, 2) {
        Some(value) => Some(float_of(node, value)?),
        None => None,
    };
    if input.shape.len() != 4 || weight.shape.len() != 4 {
        return Err(node_error(node, "Conv needs four dimensional inputs"));
    }
    let [batch, channels, height, width] = input.shape.as_slice() else {
        unreachable!("checked four dimensions")
    };
    let [out_channels, channels_per_group, k_height, k_width] = weight.shape.as_slice() else {
        unreachable!("checked four dimensions")
    };
    let group = usize::try_from(attr_int(node, "group", 1)?)
        .ok()
        .filter(|&group| group > 0)
        .ok_or_else(|| node_error(node, "Conv group is not positive"))?;
    if *channels % group != 0 || *out_channels % group != 0 || weight.shape[1] * group != *channels
    {
        return Err(node_error(node, "Conv channels do not match its group"));
    }
    let strides = attr_ints(node, "strides")?.unwrap_or_else(|| vec![1, 1]);
    let dilations = attr_ints(node, "dilations")?.unwrap_or_else(|| vec![1, 1]);
    let kernel =
        attr_ints(node, "kernel_shape")?.unwrap_or_else(|| vec![*k_height as i64, *k_width as i64]);
    if strides.len() != 2
        || dilations.len() != 2
        || kernel.len() != 2
        || kernel[0] as usize != *k_height
        || kernel[1] as usize != *k_width
    {
        return Err(node_error(node, "Conv has a wrong spatial attribute"));
    }
    let (stride_h, stride_w) = (strides[0] as usize, strides[1] as usize);
    let (dilation_h, dilation_w) = (dilations[0] as usize, dilations[1] as usize);
    if stride_h == 0 || stride_w == 0 || dilation_h == 0 || dilation_w == 0 {
        return Err(node_error(node, "Conv has a zero stride or dilation"));
    }
    let effective_h = (*k_height - 1) * dilation_h + 1;
    let effective_w = (*k_width - 1) * dilation_w + 1;
    let auto_pad = attr_string(node, "auto_pad", "NOTSET")?;
    let pads = attr_ints(node, "pads")?;
    let (pad_top, pad_left, out_h, out_w) = match auto_pad {
        "SAME_UPPER" | "SAME_LOWER" => {
            let out_h = (*height).div_ceil(stride_h);
            let out_w = (*width).div_ceil(stride_w);
            let total_h = ((out_h - 1) * stride_h + effective_h).saturating_sub(*height);
            let total_w = ((out_w - 1) * stride_w + effective_w).saturating_sub(*width);
            let (begin_h, begin_w) = if auto_pad == "SAME_UPPER" {
                (total_h / 2, total_w / 2)
            } else {
                (total_h - total_h / 2, total_w - total_w / 2)
            };
            (begin_h, begin_w, out_h, out_w)
        }
        "VALID" => (
            0,
            0,
            (*height).saturating_sub(effective_h) / stride_h + 1,
            (*width).saturating_sub(effective_w) / stride_w + 1,
        ),
        "NOTSET" => {
            let pads = pads.unwrap_or_else(|| vec![0, 0, 0, 0]);
            if pads.len() != 4 {
                return Err(node_error(node, "Conv pads do not have four numbers"));
            }
            let (pad_top, pad_left, pad_bottom, pad_right) = (
                pads[0] as usize,
                pads[1] as usize,
                pads[2] as usize,
                pads[3] as usize,
            );
            let out_h =
                ((*height + pad_top + pad_bottom).saturating_sub(effective_h)) / stride_h + 1;
            let out_w =
                ((*width + pad_left + pad_right).saturating_sub(effective_w)) / stride_w + 1;
            (pad_top, pad_left, out_h, out_w)
        }
        other => {
            return Err(node_error(node, format!("unknown Conv auto_pad {other:?}")));
        }
    };
    if out_h == 0 || out_w == 0 {
        return Err(node_error(node, "Conv makes an empty output"));
    }
    let out_channels_per_group = *out_channels / group;
    let _ = channels_per_group;
    if *k_height == 1
        && *k_width == 1
        && group == 1
        && stride_h == 1
        && stride_w == 1
        && pad_top == 0
        && pad_left == 0
        && out_h == *height
        && out_w == *width
    {
        let plane = *height * out_w;
        let mut data = vec![0f32; *batch * *out_channels * plane];
        let add_bias = |out: &mut [f32], first: usize| {
            if let Some(bias) = bias {
                for (out_channel, row) in out.chunks_mut(plane).enumerate() {
                    let value = bias.data[first + out_channel];
                    if value != 0.0 {
                        for entry in row {
                            *entry += value;
                        }
                    }
                }
            }
        };
        if *batch > 1 {
            let calculate = |(n, out): (usize, &mut [f32])| {
                let input_start = n * *channels * plane;
                let input_plane = &input.data[input_start..input_start + *channels * plane];
                gemm_into(
                    *out_channels,
                    *channels,
                    plane,
                    &weight.data,
                    input_plane,
                    out,
                );
                add_bias(out, 0);
            };
            data.par_chunks_mut(*out_channels * plane)
                .enumerate()
                .for_each(calculate);
        } else {
            gemm_columns_into(
                *out_channels,
                *channels,
                plane,
                &weight.data,
                &input.data,
                &mut data,
            );
            add_bias(&mut data, 0);
        }
        return Ok(Value::Float(FloatTensor {
            shape: vec![*batch, *out_channels, *height, out_w],
            data,
        }));
    }
    if group == 1 && (*k_height > 1 || *k_width > 1) && *batch > 1 {
        let n = out_h * out_w;
        let k = *channels * *k_height * *k_width;
        let mut data = vec![0f32; *batch * *out_channels * n];
        let add_bias = |out: &mut [f32]| {
            if let Some(bias) = bias {
                for (out_channel, row) in out.chunks_mut(n).enumerate() {
                    let value = bias.data[out_channel];
                    if value != 0.0 {
                        for entry in row {
                            *entry += value;
                        }
                    }
                }
            }
        };
        if k * n * *batch <= 2_000_000 {
            data.par_chunks_mut(*out_channels * n)
                .enumerate()
                .for_each(|(n_batch, out)| {
                    let input_start = n_batch * *channels * *height * *width;
                    let input_plane =
                        &input.data[input_start..input_start + *channels * *height * *width];
                    let mut col = vec![0f32; k * n];
                    im2col_into(
                        input_plane,
                        *channels,
                        *height,
                        *width,
                        out_h,
                        out_w,
                        *k_height,
                        *k_width,
                        stride_h,
                        stride_w,
                        dilation_h,
                        dilation_w,
                        pad_top,
                        pad_left,
                        false,
                        &mut col,
                    );
                    gemm_into(*out_channels, k, n, &weight.data, &col, out);
                    add_bias(out);
                });
        } else {
            let mut col = vec![0f32; k * n];
            for n_batch in 0..*batch {
                let input_start = n_batch * *channels * *height * *width;
                let input_plane =
                    &input.data[input_start..input_start + *channels * *height * *width];
                im2col_into(
                    input_plane,
                    *channels,
                    *height,
                    *width,
                    out_h,
                    out_w,
                    *k_height,
                    *k_width,
                    stride_h,
                    stride_w,
                    dilation_h,
                    dilation_w,
                    pad_top,
                    pad_left,
                    true,
                    &mut col,
                );
                let out = &mut data[n_batch * *out_channels * n..(n_batch + 1) * *out_channels * n];
                gemm_columns_into(*out_channels, k, n, &weight.data, &col, out);
                add_bias(out);
            }
        }
        return Ok(Value::Float(FloatTensor {
            shape: vec![*batch, *out_channels, out_h, out_w],
            data,
        }));
    }
    let mut data = vec![0f32; *batch * *out_channels * out_h * out_w];
    let rows = *batch * *out_channels * out_h;
    data.par_chunks_mut(out_w)
        .enumerate()
        .take(rows)
        .for_each(|(row_index, row)| {
            let oy = row_index % out_h;
            let temp = row_index / out_h;
            let out_channel = temp % *out_channels;
            let n = temp / *out_channels;
            let group_at = out_channel / out_channels_per_group;
            let input_channel_start = group_at * *channels / group;
            if let Some(bias) = bias {
                let value = bias.data[out_channel];
                row.fill(value);
            } else {
                row.fill(0.0);
            }
            for input_channel in 0..*channels_per_group {
                let channel = input_channel_start + input_channel;
                let input_base = ((n * *channels + channel) * *height) * *width;
                let weight_base =
                    (out_channel * *channels_per_group + input_channel) * *k_height * *k_width;
                for ky in 0..*k_height {
                    let iy = oy * stride_h + ky * dilation_h;
                    if iy < pad_top {
                        continue;
                    }
                    let iy = iy - pad_top;
                    if iy >= *height {
                        continue;
                    }
                    for kx in 0..*k_width {
                        let weight = weight.data[weight_base + ky * *k_width + kx];
                        let offset = kx * dilation_w;
                        let start_ox = if offset < pad_left {
                            (pad_left - offset).div_ceil(stride_w)
                        } else {
                            (offset - pad_left).div_ceil(stride_w)
                        };
                        let right = *width + pad_left;
                        if offset >= right {
                            continue;
                        }
                        let end_ox = out_w.min((right - offset).div_ceil(stride_w));
                        if start_ox >= end_ox {
                            continue;
                        }
                        let input_row = input_base + iy * *width;
                        if stride_w == 1 {
                            let start_ix = start_ox + offset - pad_left;
                            let end_ix = end_ox + offset - pad_left;
                            let source =
                                &input.data[input_row + start_ix..input_row + end_ix.min(*width)];
                            let count = source.len().min(end_ox - start_ox);
                            for (slot, &value) in row[start_ox..start_ox + count]
                                .iter_mut()
                                .zip(&source[..count])
                            {
                                *slot += value * weight;
                            }
                        } else {
                            for (ox, slot) in row.iter_mut().enumerate().take(end_ox).skip(start_ox)
                            {
                                let ix = ox * stride_w + offset - pad_left;
                                *slot += input.data[input_row + ix] * weight;
                            }
                        }
                    }
                }
            }
        });
    Ok(Value::Float(FloatTensor {
        shape: vec![*batch, *out_channels, out_h, out_w],
        data,
    }))
}

fn conv_transpose(node: &Node, inputs: &[Option<&Value>]) -> Result<Value, OnnxError> {
    let input = float_of(node, require_input(node, inputs, 0)?)?;
    let weight = float_of(node, require_input(node, inputs, 1)?)?;
    let bias = match optional_input(inputs, 2) {
        Some(value) => Some(float_of(node, value)?),
        None => None,
    };
    if input.shape.len() != 4 || weight.shape.len() != 4 {
        return Err(node_error(
            node,
            "ConvTranspose needs four dimensional inputs",
        ));
    }
    let [batch, channels, height, width] = input.shape.as_slice() else {
        unreachable!("checked four dimensions")
    };
    let [weight_channels, weight_out, k_height, k_width] = weight.shape.as_slice() else {
        unreachable!("checked four dimensions")
    };
    let group = usize::try_from(attr_int(node, "group", 1)?)
        .ok()
        .filter(|&group| group > 0)
        .ok_or_else(|| node_error(node, "ConvTranspose group is not positive"))?;
    if *weight_channels != *channels || *channels % group != 0 {
        return Err(node_error(node, "ConvTranspose channels do not match"));
    }
    let out_channels = weight_out * group;
    let out_per_group = *weight_out;
    let in_per_group = *channels / group;
    let strides = attr_ints(node, "strides")?.unwrap_or_else(|| vec![1, 1]);
    let dilations = attr_ints(node, "dilations")?.unwrap_or_else(|| vec![1, 1]);
    let pads = attr_ints(node, "pads")?.unwrap_or_else(|| vec![0, 0, 0, 0]);
    let kernel =
        attr_ints(node, "kernel_shape")?.unwrap_or_else(|| vec![*k_height as i64, *k_width as i64]);
    if strides.len() != 2
        || dilations.len() != 2
        || pads.len() != 4
        || kernel.len() != 2
        || kernel[0] as usize != *k_height
        || kernel[1] as usize != *k_width
    {
        return Err(node_error(
            node,
            "ConvTranspose has a wrong spatial attribute",
        ));
    }
    let (stride_h, stride_w) = (strides[0] as usize, strides[1] as usize);
    let (dilation_h, dilation_w) = (dilations[0] as usize, dilations[1] as usize);
    if stride_h == 0 || stride_w == 0 || dilation_h == 0 || dilation_w == 0 {
        return Err(node_error(
            node,
            "ConvTranspose has a zero stride or dilation",
        ));
    }
    let (pad_top, pad_left, pad_bottom, pad_right) = (
        pads[0] as usize,
        pads[1] as usize,
        pads[2] as usize,
        pads[3] as usize,
    );
    let effective_h = (*k_height - 1) * dilation_h + 1;
    let effective_w = (*k_width - 1) * dilation_w + 1;
    let out_h = (*height - 1) * stride_h + effective_h - pad_top - pad_bottom;
    let out_w = (*width - 1) * stride_w + effective_w - pad_left - pad_right;
    if out_h == 0 || out_w == 0 {
        return Err(node_error(node, "ConvTranspose makes an empty output"));
    }
    let mut data = vec![0f32; *batch * out_channels * out_h * out_w];
    let rows = *batch * out_channels * out_h;
    data.par_chunks_mut(out_w)
        .enumerate()
        .take(rows)
        .for_each(|(row_index, row)| {
            let oy = row_index % out_h;
            let temp = row_index / out_h;
            let out_channel = temp % out_channels;
            let n = temp / out_channels;
            let group_at = out_channel / out_per_group;
            let out_local = out_channel % out_per_group;
            let input_channel_start = group_at * in_per_group;
            if let Some(bias) = bias {
                row.fill(bias.data[out_channel]);
            } else {
                row.fill(0.0);
            }
            for input_channel in 0..in_per_group {
                let channel = input_channel_start + input_channel;
                let input_base = ((n * *channels + channel) * *height) * *width;
                let weight_base = (channel * weight_out + out_local) * *k_height * *k_width;
                for ky in 0..*k_height {
                    let numerator = oy + pad_top;
                    let kernel_at = ky * dilation_h;
                    if numerator < kernel_at || (numerator - kernel_at) % stride_h != 0 {
                        continue;
                    }
                    let iy = (numerator - kernel_at) / stride_h;
                    if iy >= *height {
                        continue;
                    }
                    for kx in 0..*k_width {
                        let weight_value = weight.data[weight_base + ky * *k_width + kx];
                        for (ox, slot) in row.iter_mut().enumerate() {
                            let numerator = ox + pad_left;
                            let kernel_at = kx * dilation_w;
                            if numerator < kernel_at || (numerator - kernel_at) % stride_w != 0 {
                                continue;
                            }
                            let ix = (numerator - kernel_at) / stride_w;
                            if ix >= *width {
                                continue;
                            }
                            *slot += input.data[input_base + iy * *width + ix] * weight_value;
                        }
                    }
                }
            }
        });
    Ok(Value::Float(FloatTensor {
        shape: vec![*batch, out_channels, out_h, out_w],
        data,
    }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PoolKind {
    Max,
    Average,
}

fn pool(node: &Node, inputs: &[Option<&Value>], kind: PoolKind) -> Result<Value, OnnxError> {
    let input = float_of(node, require_input(node, inputs, 0)?)?;
    if input.shape.len() != 4 {
        return Err(node_error(node, "pooling needs four dimensional input"));
    }
    let [batch, channels, height, width] = input.shape.as_slice() else {
        unreachable!("checked four dimensions")
    };
    let kernel = attr_ints(node, "kernel_shape")?
        .ok_or_else(|| node_error(node, "pooling has no kernel_shape"))?;
    if kernel.len() != 2 || kernel[0] <= 0 || kernel[1] <= 0 {
        return Err(node_error(
            node,
            "pooling kernel is not two positive numbers",
        ));
    }
    let (k_height, k_width) = (kernel[0] as usize, kernel[1] as usize);
    let strides = attr_ints(node, "strides")?.unwrap_or_else(|| vec![1, 1]);
    if strides.len() != 2 || strides[0] <= 0 || strides[1] <= 0 {
        return Err(node_error(
            node,
            "pooling strides are not two positive numbers",
        ));
    }
    let (stride_h, stride_w) = (strides[0] as usize, strides[1] as usize);
    let auto_pad = attr_string(node, "auto_pad", "NOTSET")?;
    let pads = attr_ints(node, "pads")?.unwrap_or_else(|| vec![0, 0, 0, 0]);
    if pads.len() != 4 {
        return Err(node_error(node, "pooling pads do not have four numbers"));
    }
    let ceil_mode = attr_int(node, "ceil_mode", 0)? != 0;
    let count_include_pad = attr_int(node, "count_include_pad", 0)? != 0;
    let (pad_top, pad_left, pad_bottom, pad_right) = match auto_pad {
        "SAME_UPPER" | "SAME_LOWER" => {
            let out_h = (*height).div_ceil(stride_h);
            let out_w = (*width).div_ceil(stride_w);
            let total_h = ((out_h - 1) * stride_h + k_height).saturating_sub(*height);
            let total_w = ((out_w - 1) * stride_w + k_width).saturating_sub(*width);
            let (begin_h, begin_w) = if auto_pad == "SAME_UPPER" {
                (total_h / 2, total_w / 2)
            } else {
                (total_h - total_h / 2, total_w - total_w / 2)
            };
            (begin_h, begin_w, total_h - begin_h, total_w - begin_w)
        }
        "VALID" => (0, 0, 0, 0),
        "NOTSET" => (
            pads[0] as usize,
            pads[1] as usize,
            pads[2] as usize,
            pads[3] as usize,
        ),
        other => {
            return Err(node_error(
                node,
                format!("unknown pooling auto_pad {other:?}"),
            ));
        }
    };
    let window_count =
        |size: usize, pad_top: usize, pad_bottom: usize, kernel: usize, stride: usize| {
            let space = (size + pad_top + pad_bottom).saturating_sub(kernel);
            if ceil_mode {
                space.div_ceil(stride) + 1
            } else {
                space / stride + 1
            }
        };
    let mut out_h = window_count(*height, pad_top, pad_bottom, k_height, stride_h);
    let mut out_w = window_count(*width, pad_left, pad_right, k_width, stride_w);
    if ceil_mode {
        if (out_h - 1) * stride_h >= *height + pad_top {
            out_h -= 1;
        }
        if (out_w - 1) * stride_w >= *width + pad_left {
            out_w -= 1;
        }
    }
    if out_h == 0 || out_w == 0 {
        return Err(node_error(node, "pooling makes an empty output"));
    }
    let mut data = vec![0f32; *batch * *channels * out_h * out_w];
    let rows = *batch * *channels * out_h;
    data.par_chunks_mut(out_w)
        .enumerate()
        .take(rows)
        .for_each(|(row_index, row)| {
            let oy = row_index % out_h;
            let channel_index = row_index / out_h;
            let n = channel_index / *channels;
            let channel = channel_index % *channels;
            let input_base = ((n * *channels + channel) * *height) * *width;
            for (ox, out) in row.iter_mut().enumerate() {
                let mut best = f32::NEG_INFINITY;
                let mut sum = 0f32;
                let mut count = 0usize;
                for ky in 0..k_height {
                    let y = oy * stride_h + ky;
                    if y < pad_top || y >= *height + pad_top {
                        if kind == PoolKind::Average && count_include_pad {
                            count += 1;
                        }
                        continue;
                    }
                    let iy = y - pad_top;
                    for kx in 0..k_width {
                        let x = ox * stride_w + kx;
                        if x < pad_left || x >= *width + pad_left {
                            if kind == PoolKind::Average && count_include_pad {
                                count += 1;
                            }
                            continue;
                        }
                        let ix = x - pad_left;
                        let value = input.data[input_base + iy * *width + ix];
                        if kind == PoolKind::Max {
                            best = best.max(value);
                        } else {
                            sum += value;
                            count += 1;
                        }
                    }
                }
                *out = match kind {
                    PoolKind::Max => best,
                    PoolKind::Average => sum / (count.max(1) as f32),
                };
            }
        });
    Ok(Value::Float(FloatTensor {
        shape: vec![*batch, *channels, out_h, out_w],
        data,
    }))
}

fn global_average_pool(node: &Node, inputs: &[Option<&Value>]) -> Result<Value, OnnxError> {
    let input = float_of(node, require_input(node, inputs, 0)?)?;
    if input.shape.len() != 4 {
        return Err(node_error(
            node,
            "GlobalAveragePool needs four dimensional input",
        ));
    }
    let [batch, channels, height, width] = input.shape.as_slice() else {
        unreachable!("checked four dimensions")
    };
    let plane = *height * *width;
    let mut data = Vec::with_capacity(*batch * *channels);
    for n in 0..*batch {
        for c in 0..*channels {
            let start = (n * *channels + c) * plane;
            let sum: f64 = input.data[start..start + plane]
                .iter()
                .map(|&value| f64::from(value))
                .sum();
            data.push((sum / plane.max(1) as f64) as f32);
        }
    }
    Ok(Value::Float(FloatTensor {
        shape: vec![*batch, *channels, 1, 1],
        data,
    }))
}

fn batch_norm(node: &Node, inputs: &[Option<&Value>]) -> Result<Value, OnnxError> {
    let input = float_of(node, require_input(node, inputs, 0)?)?;
    let scale = float_of(node, require_input(node, inputs, 1)?)?;
    let bias = float_of(node, require_input(node, inputs, 2)?)?;
    let mean = float_of(node, require_input(node, inputs, 3)?)?;
    let variance = float_of(node, require_input(node, inputs, 4)?)?;
    let epsilon = attr_float(node, "epsilon", 1e-5)?;
    if input.shape.len() < 2 {
        return Err(node_error(
            node,
            "BatchNormalization needs at least two dimensions",
        ));
    }
    let channels = input.shape[1];
    if scale.data.len() != channels
        || bias.data.len() != channels
        || mean.data.len() != channels
        || variance.data.len() != channels
    {
        return Err(node_error(
            node,
            "BatchNormalization inputs do not match its channels",
        ));
    }
    let per_channel = input.shape[2..].iter().product::<usize>().max(1);
    let mut data = input.data.clone();
    data.par_chunks_mut(per_channel)
        .enumerate()
        .for_each(|(at, chunk)| {
            let c = at % channels;
            let factor = scale.data[c] / (variance.data[c] + epsilon).sqrt();
            let offset = bias.data[c] - mean.data[c] * factor;
            for value in chunk {
                *value = *value * factor + offset;
            }
        });
    Ok(Value::Float(FloatTensor {
        shape: input.shape.clone(),
        data,
    }))
}

fn resize(node: &Node, inputs: &[Option<&Value>]) -> Result<Value, OnnxError> {
    let input = float_of(node, require_input(node, inputs, 0)?)?;
    let mode = attr_string(node, "mode", "nearest")?;
    let coordinate = attr_string(node, "coordinate_transformation_mode", "half_pixel")?;
    let nearest_mode = attr_string(node, "nearest_mode", "round_prefer_floor")?;
    if mode != "nearest" {
        return Err(node_error(
            node,
            format!("Resize mode {mode:?} is not supported"),
        ));
    }
    if coordinate != "asymmetric" || nearest_mode != "floor" {
        return Err(node_error(
            node,
            format!("Resize uses unsupported {coordinate:?} and {nearest_mode:?}"),
        ));
    }
    let rank = input.shape.len();
    let scales: Vec<f32> = match optional_input(inputs, 2) {
        Some(value) if !value.shape().contains(&0) => float_of(node, value)?.data.clone(),
        _ => {
            return Err(node_error(node, "Resize has no scales"));
        }
    };
    if scales.len() != rank {
        return Err(node_error(node, "Resize scales are not for each dimension"));
    }
    let mut shape = Vec::with_capacity(rank);
    for (dim, scale) in input.shape.iter().zip(&scales) {
        if *scale <= 0.0 {
            return Err(node_error(node, "Resize has a non-positive scale"));
        }
        shape.push((*dim as f32 * *scale).floor() as usize);
    }
    shape_count(&shape).ok_or_else(|| node_error(node, "the Resize is too large"))?;
    // The last dimension is mapped once, and the rows are copied in parallel.
    let last = rank - 1;
    let out_width = shape[last];
    let in_width = input.shape[last];
    let x_map: Vec<usize> = (0..out_width)
        .map(|x| {
            let source = ((x as f32) / scales[last]).floor() as usize;
            source.min(in_width - 1)
        })
        .collect();
    let rows =
        shape_count(&shape[..last]).ok_or_else(|| node_error(node, "the Resize is too large"))?;
    let mut data = vec![0f32; rows * out_width];
    let mut row_map = Vec::with_capacity(rows);
    let mut indices = vec![0usize; last];
    for _ in 0..rows {
        let mut row = 0usize;
        let mut stride = 1usize;
        for at in (0..last).rev() {
            let source = ((indices[at] as f32) / scales[at]).floor() as usize;
            row += source.min(input.shape[at] - 1) * stride;
            stride *= input.shape[at];
        }
        row_map.push(row);
        for at in (0..last).rev() {
            indices[at] += 1;
            if indices[at] < shape[at] {
                break;
            }
            indices[at] = 0;
        }
    }
    data.par_chunks_mut(out_width)
        .zip(row_map.par_iter())
        .for_each(|(out, &source_row)| {
            let source = &input.data[source_row * in_width..(source_row + 1) * in_width];
            for (x, &from) in x_map.iter().enumerate() {
                out[x] = source[from];
            }
        });
    Ok(Value::Float(FloatTensor { shape, data }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gemm::gemm_columns_into;

    fn varint(mut value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let byte = (value & 0x7F) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                return out;
            }
            out.push(byte | 0x80);
        }
    }

    fn field_varint(field: u32, value: u64) -> Vec<u8> {
        let mut out = varint(u64::from(field) << 3);
        out.extend(varint(value));
        out
    }

    fn field_bytes(field: u32, bytes: &[u8]) -> Vec<u8> {
        let mut out = varint((u64::from(field) << 3) | 2);
        out.extend(varint(bytes.len() as u64));
        out.extend_from_slice(bytes);
        out
    }

    fn string(field: u32, value: &str) -> Vec<u8> {
        field_bytes(field, value.as_bytes())
    }

    fn value_info(field: u32, name: &str) -> Vec<u8> {
        // Type with a tensor shape whose last dimension is 2.
        let dim = field_varint(1, 2);
        let shape = field_bytes(1, &dim);
        let tensor = field_bytes(2, &shape);
        let kind = field_bytes(1, &tensor);
        let mut info = string(1, name);
        info.extend(field_bytes(2, &kind));
        field_bytes(field, &info)
    }

    fn model_with(nodes: &[Vec<u8>], initializers: &[Vec<u8>]) -> Vec<u8> {
        let mut graph = Vec::new();
        for node in nodes {
            graph.extend(field_bytes(1, node));
        }
        for init in initializers {
            graph.extend(field_bytes(5, init));
        }
        graph.extend(value_info(11, "x"));
        graph.extend(value_info(12, "y"));
        field_bytes(7, &graph)
    }

    fn node(op: &str, name: &str) -> Vec<u8> {
        let mut node = string(1, "x");
        node.extend(string(2, "y"));
        node.extend(string(3, name));
        node.extend(string(4, op));
        node
    }

    #[test]
    fn unknown_operators_are_named_before_anything_runs() {
        let bytes = model_with(&[node("NoSuchOp", "bad")], &[]);
        assert_eq!(
            Model::load(&bytes).unwrap_err(),
            OnnxError::Operator {
                op: "NoSuchOp".to_owned(),
                node: "bad".to_owned(),
            }
        );
    }

    #[test]
    fn unknown_attributes_are_named_before_anything_runs() {
        let mut bad = node("Relu", "relu");
        let mut attr = string(1, "what");
        attr.extend(field_varint(20, 4));
        bad.extend(field_bytes(5, &attr));
        let bytes = model_with(&[bad], &[]);
        assert_eq!(
            Model::load(&bytes).unwrap_err(),
            OnnxError::AttributeType {
                op: "Relu".to_owned(),
                node: "relu".to_owned(),
                attribute: "what".to_owned(),
                attr_type: 4,
            }
        );
    }

    #[test]
    fn unknown_tensor_types_are_named() {
        let mut tensor = field_varint(1, 1);
        tensor.extend(field_varint(2, 10));
        tensor.extend(string(8, "half"));
        let bytes = model_with(&[], &[tensor]);
        assert_eq!(
            Model::load(&bytes).unwrap_err(),
            OnnxError::TensorType {
                name: "half".to_owned(),
                data_type: 10,
            }
        );
    }

    #[test]
    fn tensor_lengths_are_checked() {
        let mut tensor = field_varint(1, 1);
        tensor.extend(field_varint(2, 1));
        tensor.extend(string(8, "short"));
        tensor.extend(field_bytes(9, b"abc"));
        let bytes = model_with(&[], &[tensor]);
        assert_eq!(
            Model::load(&bytes).unwrap_err(),
            OnnxError::TensorSize {
                name: "short".to_owned(),
                expected: 4,
                found: 3,
            }
        );
    }

    #[test]
    fn a_truncated_file_is_an_error() {
        assert_eq!(Model::load(&[]).unwrap_err(), OnnxError::Truncated);
        assert_eq!(
            Model::load(&[0x3A, 0x05, 0x01]).unwrap_err(),
            OnnxError::Truncated
        );
    }

    #[test]
    fn the_output_shape_is_read() {
        let bytes = model_with(&[node("Identity", "id")], &[]);
        let model = Model::load(&bytes).unwrap();
        assert_eq!(model.output_last_dim(), Some(2));
        let input = Value::Float(FloatTensor {
            shape: vec![2],
            data: vec![1.0, 2.0],
        });
        let output = model.run(input).unwrap();
        assert_eq!(output.shape(), &[2]);
    }
    #[test]
    fn the_add_and_mul_shapes_broadcast() {
        let node = Node {
            name: "add".to_owned(),
            op: "Add".to_owned(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            attrs: HashMap::new(),
        };
        let a = Value::Float(FloatTensor {
            shape: vec![2, 3, 4],
            data: (0..24).map(|v| v as f32).collect(),
        });
        let b = Value::Float(FloatTensor {
            shape: vec![1, 3, 1],
            data: vec![10.0, 20.0, 30.0],
        });
        let out = eval(&node, &[Some(&a), Some(&b)]).unwrap().remove(0);
        assert_eq!(out.shape(), &[2, 3, 4]);
        let Value::Float(out) = out else {
            panic!("not a float tensor")
        };
        let expect =
            |n: usize, c: usize, x: usize| (n * 12 + c * 4 + x) as f32 + (c + 1) as f32 * 10.0;
        for n in 0..2 {
            for c in 0..3 {
                for x in 0..4 {
                    assert_eq!(out.data[n * 12 + c * 4 + x], expect(n, c, x));
                }
            }
        }

        let a = Value::Float(FloatTensor {
            shape: vec![2, 3],
            data: vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
        });
        let b = Value::Float(FloatTensor {
            shape: vec![3],
            data: vec![10.0, 20.0, 30.0],
        });
        let node = Node {
            op: "Mul".to_owned(),
            ..node
        };
        let out = eval(&node, &[Some(&a), Some(&b)]).unwrap().remove(0);
        let Value::Float(out) = out else {
            panic!("not a float tensor")
        };
        assert_eq!(out.data, vec![10.0, 40.0, 90.0, 40.0, 100.0, 180.0]);
    }

    #[test]
    fn matrix_multiplication_is_multithreaded_and_right() {
        let m = 16;
        let k = 64;
        let n = 640;
        let a: Vec<f32> = (0..m * k).map(|at| ((at * 7) % 53) as f32 / 53.0).collect();
        let b: Vec<f32> = (0..k * n)
            .map(|at| ((at * 11) % 41) as f32 / 41.0)
            .collect();
        let mut out = vec![0f32; m * n];
        gemm_columns_into(m, k, n, &a, &b, &mut out);
        for row in 0..m {
            for col in [0, 1, 7, 123, n - 1] {
                let mut total = 0f32;
                for inner in 0..k {
                    total += a[row * k + inner] * b[inner * n + col];
                }
                assert!((out[row * n + col] - total).abs() < 1e-3, "{row},{col}");
            }
        }
    }

    #[test]
    fn a_one_by_one_convolution_gives_the_matrix_product() {
        let input = Value::Float(FloatTensor {
            shape: vec![1, 2, 2, 2],
            data: vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0],
        });
        let weight = Value::Float(FloatTensor {
            shape: vec![2, 2, 1, 1],
            data: vec![1.0, 0.0, 0.0, 1.0],
        });
        let node = Node {
            name: "conv".to_owned(),
            op: "Conv".to_owned(),
            inputs: vec!["x".to_owned(), "w".to_owned()],
            outputs: vec!["y".to_owned()],
            attrs: HashMap::new(),
        };
        let out = eval(&node, &[Some(&input), Some(&weight)])
            .unwrap()
            .remove(0);
        let Value::Float(out) = out else {
            panic!("not a float tensor")
        };
        assert_eq!(out.shape, [1, 2, 2, 2]);
        assert_eq!(out.data, [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
    }

    #[test]
    fn resize_maps_nearest_pixels() {
        let input = Value::Float(FloatTensor {
            shape: vec![1, 1, 2, 2],
            data: vec![1.0, 2.0, 3.0, 4.0],
        });
        let scales = Value::Float(FloatTensor {
            shape: vec![4],
            data: vec![1.0, 1.0, 2.0, 2.0],
        });
        let mut attrs = HashMap::new();
        attrs.insert("mode".to_owned(), Attribute::String("nearest".to_owned()));
        attrs.insert(
            "coordinate_transformation_mode".to_owned(),
            Attribute::String("asymmetric".to_owned()),
        );
        attrs.insert(
            "nearest_mode".to_owned(),
            Attribute::String("floor".to_owned()),
        );
        let node = Node {
            name: "resize".to_owned(),
            op: "Resize".to_owned(),
            inputs: vec!["x".to_owned(), "roi".to_owned(), "scales".to_owned()],
            outputs: vec!["y".to_owned()],
            attrs,
        };
        let out = eval(&node, &[Some(&input), None, Some(&scales)])
            .unwrap()
            .remove(0);
        let Value::Float(out) = out else {
            panic!("not a float tensor")
        };
        assert_eq!(out.shape, [1, 1, 4, 4]);
        assert_eq!(
            out.data,
            [
                1.0, 1.0, 2.0, 2.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0, 3.0, 3.0, 4.0, 4.0,
            ]
        );
    }
    #[test]
    fn a_batch_and_channel_gate_broadcast() {
        let node = Node {
            name: "gate".to_owned(),
            op: "Mul".to_owned(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            attrs: HashMap::new(),
        };
        let a = Value::Float(FloatTensor {
            shape: vec![2, 2, 2, 2],
            data: (0..16).map(|v| v as f32).collect(),
        });
        let b = Value::Float(FloatTensor {
            shape: vec![2, 2, 1, 1],
            data: vec![10.0, 20.0, 30.0, 40.0],
        });
        let out = eval(&node, &[Some(&a), Some(&b)]).unwrap().remove(0);
        let Value::Float(out) = out else {
            panic!("not a float tensor")
        };
        assert_eq!(out.shape, [2, 2, 2, 2]);
        let gates = [10.0, 20.0, 30.0, 40.0];
        for (at, &value) in out.data.iter().enumerate() {
            let gate = gates[(at / 4) % 4];
            assert_eq!(value, at as f32 * gate);
        }
    }

    #[test]
    fn gelu_is_fused_into_one_node() {
        let float = |data: Vec<f32>| {
            Value::Float(FloatTensor {
                shape: vec![data.len()],
                data,
            })
        };
        let initializers = HashMap::from([
            ("c1".to_owned(), float(vec![1.0])),
            ("c2".to_owned(), float(vec![1.0])),
            ("c3".to_owned(), float(vec![0.5])),
        ]);
        let node = |op: &str, name: &str, inputs: &[&str], outputs: &[&str]| Node {
            name: name.to_owned(),
            op: op.to_owned(),
            inputs: inputs.iter().map(|s| (*s).to_owned()).collect(),
            outputs: outputs.iter().map(|s| (*s).to_owned()).collect(),
            attrs: HashMap::new(),
        };
        let mut nodes = vec![
            node("Div", "div", &["x", "c1"], &["d"]),
            node("Erf", "erf", &["d"], &["e"]),
            node("Add", "add", &["e", "c2"], &["a"]),
            node("Mul", "mul1", &["x", "a"], &["m1"]),
            node("Mul", "mul2", &["m1", "c3"], &["y"]),
        ];
        fuse_gelu(&mut nodes, &initializers);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].op, "Gelu");
        assert_eq!(nodes[0].outputs, ["y"]);
        let x = Value::Float(FloatTensor {
            shape: vec![2],
            data: vec![0.5, -1.0],
        });
        let constants: Vec<Value> = ["c1", "c2", "c3"]
            .iter()
            .map(|name| initializers[*name].clone())
            .collect();
        let out = eval(
            &nodes[0],
            &[
                Some(&x),
                Some(&constants[0]),
                Some(&constants[1]),
                Some(&constants[2]),
            ],
        )
        .unwrap()
        .remove(0);
        let Value::Float(out) = out else {
            panic!("not a float tensor")
        };
        let reference = |value: f64| 0.5 * value * (1.0 + erf64(value));
        assert!((out.data[0] as f64 - reference(0.5)).abs() < 1e-5);
        assert!((out.data[1] as f64 - reference(-1.0)).abs() < 1e-5);
    }

    fn erf64(x: f64) -> f64 {
        // Simpson's rule with many steps, only for the test.
        let steps = 20_000;
        let dx = x / steps as f64;
        let mut sum = 0.5 * ((0.0f64).exp() + (-(x * x)).exp());
        for step in 1..steps {
            let at = x * step as f64 / steps as f64;
            sum += (-(at * at)).exp();
        }
        sum * dx * 2.0 / std::f64::consts::PI.sqrt()
    }

    #[test]
    fn fast_math_functions_are_close() {
        assert!((erf_f32(1.0) - 0.842_700_8).abs() < 1e-5);
        assert!((erf_f32(-0.5) + 0.520_499_9).abs() < 1e-5);
        assert!((fast_exp_neg(-1.0) - 0.367_879_4).abs() < 1e-5);
        assert!((fast_exp_neg(-10.0) - 4.539_993e-5).abs() < 1e-8);
    }
    #[test]
    fn a_linear_softmax_is_fused_and_right() {
        let initializers = HashMap::from([
            (
                "w".to_owned(),
                Value::Float(FloatTensor {
                    shape: vec![2, 3],
                    data: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                }),
            ),
            (
                "b".to_owned(),
                Value::Float(FloatTensor {
                    shape: vec![3],
                    data: vec![0.1, 0.2, 0.3],
                }),
            ),
        ]);
        let node = |op: &str, name: &str, inputs: &[&str], outputs: &[&str]| Node {
            name: name.to_owned(),
            op: op.to_owned(),
            inputs: inputs.iter().map(|s| (*s).to_owned()).collect(),
            outputs: outputs.iter().map(|s| (*s).to_owned()).collect(),
            attrs: HashMap::new(),
        };
        let mut nodes = vec![
            node("MatMul", "mm", &["x", "w"], &["m"]),
            node("Add", "bias", &["m", "b"], &["a"]),
            Node {
                attrs: HashMap::from([("axis".to_owned(), Attribute::Int(2))]),
                ..node("Softmax", "soft", &["a"], &["y"])
            },
        ];
        fuse_linear_softmax(&mut nodes, &initializers);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].op, "LinearSoftmax");
        let x = Value::Float(FloatTensor {
            shape: vec![1, 2, 2],
            data: vec![1.0, 0.0, 0.0, 1.0],
        });
        let w = initializers["w"].clone();
        let b = initializers["b"].clone();
        let out = eval(&nodes[0], &[Some(&x), Some(&w), Some(&b)])
            .unwrap()
            .remove(0);
        let Value::Float(out) = out else {
            panic!("not a float tensor")
        };
        assert_eq!(out.shape, [1, 2, 3]);
        for (at, row) in out.data.chunks(3).enumerate() {
            assert!((row.iter().sum::<f32>() - 1.0).abs() < 1e-5);
            let highest = row
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map(|(at, _)| at);
            assert_eq!(highest, Some(at));
        }
    }

    #[test]
    fn a_bias_after_a_convolution_is_fused_into_it() {
        let initializers = HashMap::from([
            (
                "w".to_owned(),
                Value::Float(FloatTensor {
                    shape: vec![2, 1, 1, 1],
                    data: vec![2.0, 3.0],
                }),
            ),
            (
                "b".to_owned(),
                Value::Float(FloatTensor {
                    shape: vec![1, 2, 1, 1],
                    data: vec![10.0, 20.0],
                }),
            ),
        ]);
        let node = |op: &str, name: &str, inputs: &[&str], outputs: &[&str]| Node {
            name: name.to_owned(),
            op: op.to_owned(),
            inputs: inputs.iter().map(|s| (*s).to_owned()).collect(),
            outputs: outputs.iter().map(|s| (*s).to_owned()).collect(),
            attrs: HashMap::new(),
        };
        let mut nodes = vec![
            node("Conv", "conv", &["x", "w"], &["c"]),
            node("Add", "bias", &["c", "b"], &["y"]),
        ];
        fuse_conv_bias(&mut nodes, &initializers);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].op, "Conv");
        assert_eq!(nodes[0].inputs, ["x", "w", "b"]);
        assert_eq!(nodes[0].outputs, ["y"]);
        let x = Value::Float(FloatTensor {
            shape: vec![1, 1, 2, 2],
            data: vec![1.0, 2.0, 3.0, 4.0],
        });
        let w = initializers["w"].clone();
        let b = initializers["b"].clone();
        let out = eval(&nodes[0], &[Some(&x), Some(&w), Some(&b)])
            .unwrap()
            .remove(0);
        let Value::Float(out) = out else {
            panic!("not a float tensor")
        };
        assert_eq!(out.shape, [1, 2, 2, 2]);
        assert_eq!(out.data, [12.0, 14.0, 16.0, 18.0, 23.0, 26.0, 29.0, 32.0]);
    }

    #[test]
    fn unary_operators_can_work_in_place() {
        let node = |op: &str| Node {
            name: op.to_owned(),
            op: op.to_owned(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            attrs: HashMap::new(),
        };
        let mut value = Value::Float(FloatTensor {
            shape: vec![3],
            data: vec![-1.0, 0.0, 2.0],
        });
        apply_in_place(&node("Relu"), &mut value).unwrap();
        let Value::Float(tensor) = &value else {
            panic!("not a float tensor")
        };
        assert_eq!(tensor.data, [0.0, 0.0, 2.0]);
        apply_in_place(&node("Sigmoid"), &mut value).unwrap();
        let Value::Float(tensor) = &value else {
            panic!("not a float tensor")
        };
        assert!((tensor.data[0] - 0.5).abs() < 1e-5);
        assert!((tensor.data[1] - 0.5).abs() < 1e-5);
        assert!((tensor.data[2] - (1.0 / (1.0 + (-2.0f32).exp()))).abs() < 1e-5);
    }
}
