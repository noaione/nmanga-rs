//! A small ONNX reader and CPU evaluator, for the operators that the OCR models use.
//!
//! The model is read straight from the protobuf bytes. Everything that is not known is refused
//! before a single node runs, so a model that runs does not stop half way on an operator that is
//! missing.

use std::collections::HashMap;

use rayon::prelude::*;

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
        let model = parse_model(bytes)?;
        model.check()?;
        Ok(model)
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
            let outputs = {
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
            let (shape, pairs) = broadcast_float(node, a, b)?;
            Value::Float(FloatTensor {
                shape,
                data: pairs.map(|(a, b)| a.powf(b)).collect(),
            })
        }
        "Sqrt" => unary_float(node, inputs, |x| x.sqrt())?,
        "Erf" => unary_float(node, inputs, |x| erf(f64::from(x)) as f32)?,
        "Relu" => unary_float(node, inputs, |x| x.max(0.0))?,
        "Sigmoid" => unary_float(node, inputs, |x| 1.0 / (1.0 + (-x).exp()))?,
        "HardSigmoid" => {
            let alpha = attr_float(node, "alpha", 0.2)?;
            let beta = attr_float(node, "beta", 0.5)?;
            unary_float(node, inputs, |x| (alpha * x + beta).clamp(0.0, 1.0))?
        }
        "Identity" => require_input(node, inputs, 0)?.clone(),
        "Softmax" => softmax(node, inputs)?,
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
    f: impl Fn(f32) -> f32,
) -> Result<Value, OnnxError> {
    let input = float_of(node, require_input(node, inputs, 0)?)?;
    Ok(Value::Float(FloatTensor {
        shape: input.shape.clone(),
        data: input.data.iter().map(|&x| f(x)).collect(),
    }))
}

fn erf(x: f64) -> f64 {
    // Abramowitz and Stegun, 7.1.26. Good to about 1.5e-7.
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let x = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * x);
    let y = 1.0
        - (((((1.061_405_429 * t - 1.453_152_027) * t + 1.421_413_741) * t - 0.284_496_736) * t
            + 0.254_829_592)
            * t
            * (-x * x).exp());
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

fn binary(
    node: &Node,
    a: &Value,
    b: &Value,
    f: impl Fn(f32, f32) -> f32,
) -> Result<Value, OnnxError> {
    let a = float_of(node, a)?;
    let b = float_of(node, b)?;
    let (shape, pairs) = broadcast_float(node, a, b)?;
    let data = pairs.map(|(a, b)| f(a, b)).collect();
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
    Ok(Value::Float(FloatTensor {
        shape: input.shape.clone(),
        data,
    }))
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
    let axes = match attr_ints(node, "axes")? {
        Some(values) => values
            .into_iter()
            .map(|value| normalize_axis(node, value, rank))
            .collect::<Result<Vec<_>, _>>()?,
        None => (0..rank).collect(),
    };
    let keepdims = attr_int(node, "keepdims", 1)? != 0;
    let mut shape = Vec::new();
    let mut out_strides = vec![0usize; rank];
    let mut stride = 1usize;
    for at in (0..rank).rev() {
        if axes.contains(&at) {
            if keepdims {
                shape.push(1);
            }
            out_strides[at] = 0;
        } else {
            shape.push(input.shape[at]);
            out_strides[at] = stride;
            stride *= input.shape[at];
        }
    }
    shape.reverse();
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
        // The strides of each batch in the output data, for each batch index.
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
    data.par_chunks_mut(m * n)
        .enumerate()
        .for_each(|(batch_at, out)| {
            let (a_base, b_base) = batch_strides[batch_at];
            for row in 0..m {
                let out_row = &mut out[row * n..(row + 1) * n];
                for inner in 0..k {
                    let a_value = a.data[a_base + row * k + inner];
                    let b_row = &b.data[b_base + inner * n..b_base + (inner + 1) * n];
                    for col in 0..n {
                        out_row[col] += a_value * b_row[col];
                    }
                }
            }
        });
    Ok(Value::Float(FloatTensor {
        shape: output_shape,
        data,
    }))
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
            let mut sum = vec![0f32; out_w];
            if let Some(bias) = bias {
                let value = bias.data[out_channel];
                sum.fill(value);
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
                        if offset < pad_left {
                            // Only some outputs are inside the input.
                            let start_ox = (pad_left - offset).div_ceil(stride_w);
                            for (ox, slot) in sum.iter_mut().enumerate().skip(start_ox) {
                                let ix = ox * stride_w + offset - pad_left;
                                if ix >= *width {
                                    break;
                                }
                                *slot += input.data[input_base + iy * *width + ix] * weight;
                            }
                        } else {
                            let start_ix = offset - pad_left;
                            let start_ox = start_ix.div_ceil(stride_w);
                            for (ox, slot) in sum.iter_mut().enumerate().skip(start_ox) {
                                let ix = ox * stride_w + offset - pad_left;
                                if ix >= *width {
                                    break;
                                }
                                *slot += input.data[input_base + iy * *width + ix] * weight;
                            }
                        }
                    }
                }
            }
            row.copy_from_slice(&sum);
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
            let mut sum = vec![0f32; out_w];
            if let Some(bias) = bias {
                sum.fill(bias.data[out_channel]);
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
                        for (ox, slot) in sum.iter_mut().enumerate() {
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
            row.copy_from_slice(&sum);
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
    let count = shape_count(&shape).ok_or_else(|| node_error(node, "the Resize is too large"))?;
    let mut old_strides = vec![1usize; rank];
    for at in (0..rank).rev() {
        if at + 1 < rank {
            old_strides[at] = old_strides[at + 1] * input.shape[at + 1];
        }
    }
    let mut map = Vec::with_capacity(count);
    let mut indices = vec![0usize; rank];
    for _ in 0..count {
        let mut old = 0usize;
        for at in 0..rank {
            let source = ((indices[at] as f32) / scales[at]).floor() as usize;
            let source = source.min(input.shape[at] - 1);
            old += source * old_strides[at];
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
    let data = map.into_iter().map(|at| input.data[at]).collect();
    Ok(Value::Float(FloatTensor { shape, data }))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
