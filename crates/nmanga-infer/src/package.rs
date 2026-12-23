//! Reading `.ummodel` packages and making them from checkpoints. Neither starts a GPU.

use std::fs::{self, File};
use std::io;
use std::path::Path;

use nmanga_core::rename::rename_no_replace;
use pemulih_gambar_common::{InspectError, ModelPayload, inspect_model};
use pemulih_gambar_export::{ExportError, export_model};

pub use pemulih_gambar_common::{ModelFamily, PackageModelInfo};

/// The checkpoint files a package can be made from.
pub const CHECKPOINT_EXTENSIONS: [&str; 4] = ["safetensors", "pth", "pt", "ckpt"];

#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    #[error(transparent)]
    Inspect(#[from] InspectError),
    #[error(transparent)]
    Export(#[from] ExportError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// What the package at `path` declares. One that this build cannot run has `problems`.
pub fn read(path: &Path) -> Result<PackageModelInfo, PackageError> {
    Ok(inspect_model(path)?)
}

/// Packs `checkpoint` into a new package at `output`, whose name ends in `.ummodel`. Nothing that is
/// there is replaced. `kernel` is the family that the checkpoint has to be.
pub fn export(
    checkpoint: &Path,
    output: &Path,
    kernel: Option<&str>,
) -> Result<PackageModelInfo, PackageError> {
    // The runtime replaces what is there, so it writes in a folder of its own first.
    let folder = output.parent().filter(|path| !path.as_os_str().is_empty());
    let temp = tempfile::tempdir_in(folder.unwrap_or(Path::new(".")))?;
    let made = temp.path().join(output.file_name().unwrap_or_default());
    export_model(checkpoint, &made, kernel)?;
    // The runtime leaves a file that only its owner can read. Give it what a new file gets.
    let plain = temp.path().join("plain");
    File::create(&plain)?;
    fs::set_permissions(&made, fs::metadata(&plain)?.permissions())?;
    rename_no_replace(&made, output)?;
    read(output)
}

/// What `info` says, as pairs of a label and a value.
pub fn facts(info: &PackageModelInfo) -> Vec<(&'static str, String)> {
    let family = match info.family_name {
        Some(name) => name.into(),
        None => format!("unknown, number {}", info.family),
    };
    let state = if info.supported() {
        "supported"
    } else {
        "unsupported"
    };
    let mut facts = vec![
        ("package", info.path.display().to_string()),
        ("family", family),
        ("schema", info.schema.to_string()),
        ("state", state.into()),
        ("size", size(info.size)),
        ("sha256", info.digest.clone()),
    ];
    for section in &info.sections {
        let (id, name, length) = (section.id, &section.name, size(section.length));
        facts.push(("section", format!("{id} {name}: {length}")));
    }
    if let Some(payload) = &info.payload {
        payload_facts(payload, &mut facts);
    }
    for problem in &info.problems {
        facts.push(("problem", problem.clone()));
    }
    facts
}

fn payload_facts(payload: &ModelPayload, facts: &mut Vec<(&'static str, String)>) {
    let (weights, checkpoint) = match payload {
        ModelPayload::GateRV3(m) => {
            let io = (m.input_channels, m.output_channels, m.scale);
            geometry(facts, io, Some(m.alignment), Some(m.base_channels));
            facts.push(("tensors", m.tensors.to_string()));
            facts.push(("operations", m.operations.to_string()));
            let kinds: Vec<String> = m
                .op_kinds
                .iter()
                .map(|(name, count)| format!("{name} {count}"))
                .collect();
            if !kinds.is_empty() {
                facts.push(("operation kinds", kinds.join(", ")));
            }
            (m.weight_bytes, m.checkpoint.as_deref())
        }
        ModelPayload::GateRV2(m) => {
            let io = (m.input_channels, m.output_channels, m.scale);
            geometry(facts, io, Some(m.alignment), Some(m.base_channels));
            facts.extend([
                ("encoder", list(&m.encoder_depths)),
                ("decoder", list(&m.decoder_depths)),
                ("latent blocks", m.latent_blocks.to_string()),
                ("attention eps", m.attention_eps.to_string()),
                // The runtime counts tensors here, not the numbers in them.
                ("parameter tensors", m.parameters.to_string()),
            ]);
            (m.weight_bytes, m.checkpoint.as_deref())
        }
        ModelPayload::MoESR(m) => {
            let io = (m.input_channels, m.output_channels, m.scale);
            geometry(facts, io, Some(m.alignment), Some(m.base_channels));
            let (full, reduced) = (m.full_blocks, m.reduced_blocks);
            let blocks = format!("{full} full resolution, {reduced} reduced resolution");
            let (full, reduced) = (m.full_hidden, m.reduced_hidden);
            facts.extend([
                ("groups", m.groups.to_string()),
                ("blocks per group", blocks),
                ("hidden channels", format!("full {full}, reduced {reduced}")),
            ]);
            (m.weight_bytes, Some(m.checkpoint.as_str()))
        }
        ModelPayload::GFISRv2(m) => {
            let io = (m.input_channels, m.output_channels, m.scale);
            geometry(facts, io, None, Some(m.base_channels));
            facts.extend([
                ("blocks", m.blocks.to_string()),
                ("hidden channels", m.hidden_channels.to_string()),
                ("Fourier channels", m.fourier_channels.to_string()),
            ]);
            (m.weight_bytes, Some(m.checkpoint.as_str()))
        }
        ModelPayload::SMoSR(m) => {
            let io = (m.input_channels, m.output_channels, m.scale);
            geometry(facts, io, None, Some(m.base_channels));
            let (first, middle, end) = (m.first_blocks, m.middle_blocks, m.end_blocks);
            facts.extend([
                ("blocks", format!("{first} + {middle} + {end}")),
                ("reflection padding", pixels(m.reflection_padding)),
            ]);
            (m.weight_bytes, Some(m.checkpoint.as_str()))
        }
        ModelPayload::FiGSR(m) => {
            let io = (m.input_channels, m.output_channels, m.scale);
            geometry(facts, io, Some(m.alignment), Some(m.base_channels));
            let (square, band) = (m.square_kernel, m.band_kernel);
            facts.extend([
                ("blocks", format!("2 groups of {}", m.blocks_per_group)),
                ("hidden channels", m.hidden_channels.to_string()),
                ("Fourier channels", m.fourier_channels.to_string()),
                ("spatial kernels", format!("{square}x{square} and 1x{band}")),
                ("reflection padding", pixels(m.reflection_padding)),
            ]);
            (m.weight_bytes, Some(m.checkpoint.as_str()))
        }
        ModelPayload::MoSR(m) => {
            let io = (m.input_channels, m.output_channels, m.scale);
            geometry(facts, io, None, None);
            let mut upsampler = m.upsampler.clone();
            if m.dysample_groups > 0 {
                let groups = m.dysample_groups;
                upsampler = format!("{upsampler} with {groups} DySample groups per axis");
            }
            facts.extend([
                ("blocks", m.blocks.to_string()),
                ("dim", m.dim.to_string()),
                ("hidden channels", m.hidden.to_string()),
                ("depthwise kernels", format!("{0}x{0}", m.kernel_size)),
                ("upsampler", upsampler),
            ]);
            (m.weight_bytes, Some(m.checkpoint.as_str()))
        }
        ModelPayload::ESRGAN(m) => {
            let io = (m.input_channels, m.output_channels, m.scale);
            geometry(facts, io, None, None);
            facts.extend([
                ("RRDB blocks", m.num_blocks.to_string()),
                ("filters", m.num_filters.to_string()),
                ("growth channels", m.growth_channels.to_string()),
                ("upsample stages", m.upsample_stages.to_string()),
            ]);
            if m.shuffle_factor > 1 {
                facts.push(("unshuffle", format!("{}x", m.shuffle_factor)));
            }
            (m.weight_bytes, Some(m.checkpoint.as_str()))
        }
        ModelPayload::Dat2(m) => {
            let io = (m.input_channels, m.output_channels, m.scale);
            geometry(facts, io, None, None);
            let blocks = format!("{} groups x {}", m.residual_groups, m.depth);
            facts.extend([
                ("embed dim", m.embed_dim.to_string()),
                ("blocks", blocks),
                ("heads", m.heads.to_string()),
                ("split", format!("{}x{}", m.split_h, m.split_w)),
                ("hidden channels", m.hidden_channels.to_string()),
                ("feature channels", m.feature_channels.to_string()),
            ]);
            (m.weight_bytes, Some(m.checkpoint.as_str()))
        }
        ModelPayload::Span(m) => {
            let io = (m.input_channels, m.output_channels, m.scale);
            geometry(facts, io, None, Some(m.base_channels));
            facts.push(("blocks", m.blocks.to_string()));
            (m.weight_bytes, Some(m.checkpoint.as_str()))
        }
        ModelPayload::Fdat(m) => {
            let layout = m.layout;
            // Always RGB, so the package does not say.
            geometry(facts, (3, 3, layout.scale), None, None);
            if layout.unshuffle > 1 {
                facts.push(("unshuffle", format!("{}x", layout.unshuffle)));
            }
            let blocks = format!("{} groups x {}", layout.groups, layout.depth);
            facts.extend([
                ("embed dim", layout.embed_dim.to_string()),
                ("blocks", blocks),
                ("heads", layout.heads.to_string()),
                ("ffn dim", layout.ffn_dim.to_string()),
                ("aim dim", layout.aim_dim.to_string()),
            ]);
            (m.weight_bytes, Some(m.checkpoint.as_str()))
        }
    };
    facts.push(("weights", size(weights)));
    if let Some(checkpoint) = checkpoint {
        facts.push(("checkpoint", checkpoint.into()));
    }
}

/// The facts that nearly every family has.
fn geometry(
    facts: &mut Vec<(&'static str, String)>,
    (input, output, scale): (u32, u32, u32),
    padding: Option<u32>,
    base: Option<u32>,
) {
    facts.push(("channels", format!("{input} -> {output}")));
    facts.push(("scale", format!("x{scale}")));
    if let Some(padding) = padding {
        facts.push(("padding", pixels(padding)));
    }
    if let Some(base) = base {
        facts.push(("base channels", base.to_string()));
    }
}

fn pixels(count: u32) -> String {
    format!("{count} pixels")
}

/// Such as `2, 2, 4`.
fn list(numbers: &[u32]) -> String {
    let numbers: Vec<String> = numbers.iter().map(u32::to_string).collect();
    numbers.join(", ")
}

/// Such as `2.00 KiB (2,048 bytes)`.
fn size(bytes: u64) -> String {
    let digits = bytes.to_string();
    let mut grouped = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    for (unit, scale) in [("GiB", 1u64 << 30), ("MiB", 1 << 20), ("KiB", 1 << 10)] {
        if bytes >= scale {
            let amount = bytes as f64 / scale as f64;
            return format!("{amount:.2} {unit} ({grouped} bytes)");
        }
    }
    format!("{grouped} bytes")
}

#[cfg(test)]
mod tests {
    use pemulih_gambar_common::schema::FdatLayoutSpec;
    use pemulih_gambar_common::{
        Dat2Metadata, EsrganMetadata, FdatMetadata, FiGSRMetadata, GFISRv2Metadata,
        GateRV2Metadata, GateRV3Metadata, MoESRMetadata, MoSRMetadata, ModelSectionInfo,
        SMoSRMetadata, SpanMetadata,
    };

    use super::*;

    fn info(family: ModelFamily, payload: Option<ModelPayload>) -> PackageModelInfo {
        PackageModelInfo {
            path: "page.ummodel".into(),
            size: 2048,
            version: 1,
            family: family.id(),
            family_name: Some(family.name()),
            schema: 1,
            digest: "abc123".into(),
            sections: vec![ModelSectionInfo {
                id: 3,
                name: "weights".into(),
                offset: 64,
                length: 1984,
            }],
            payload,
            problems: Vec::new(),
        }
    }

    fn lines(info: &PackageModelInfo) -> Vec<String> {
        facts(info)
            .iter()
            .map(|(label, value)| format!("{label}: {value}"))
            .collect()
    }

    #[test]
    fn a_report_covers_the_header_and_the_schedule() {
        let payload = ModelPayload::GateRV3(GateRV3Metadata {
            input_channels: 3,
            output_channels: 3,
            base_channels: 32,
            scale: 1,
            alignment: 16,
            tensors: 12,
            operations: 9,
            weight_bytes: 1024,
            checkpoint: Some("0a1b".into()),
            op_kinds: vec![("Conv".into(), 4), ("Silu".into(), 5)],
        });
        assert_eq!(
            lines(&info(ModelFamily::GateRV3, Some(payload))),
            [
                "package: page.ummodel",
                "family: gaterv3",
                "schema: 1",
                "state: supported",
                "size: 2.00 KiB (2,048 bytes)",
                "sha256: abc123",
                "section: 3 weights: 1.94 KiB (1,984 bytes)",
                "channels: 3 -> 3",
                "scale: x1",
                "padding: 16 pixels",
                "base channels: 32",
                "tensors: 12",
                "operations: 9",
                "operation kinds: Conv 4, Silu 5",
                "weights: 1.00 KiB (1,024 bytes)",
                "checkpoint: 0a1b",
            ]
        );
    }

    #[test]
    fn every_family_reports_its_architecture() {
        let (input_channels, output_channels, weight_bytes) = (3, 3, 100);
        let checkpoint = || "0a1b".to_string();
        let families = [
            (
                ModelFamily::GateRV2,
                ModelPayload::GateRV2(GateRV2Metadata {
                    input_channels,
                    output_channels,
                    base_channels: 32,
                    scale: 1,
                    alignment: 4,
                    encoder_depths: vec![1, 1],
                    decoder_depths: vec![1, 2],
                    latent_blocks: 2,
                    attention_eps: 0.001,
                    parameters: 1000,
                    weight_bytes,
                    checkpoint: None,
                }),
                "channels: 3 -> 3|scale: x1|padding: 4 pixels|base channels: 32|encoder: 1, 1|\
                 decoder: 1, 2|latent blocks: 2|attention eps: 0.001|parameter tensors: 1000",
            ),
            (
                ModelFamily::MoESR,
                ModelPayload::MoESR(MoESRMetadata {
                    input_channels,
                    output_channels,
                    scale: 4,
                    alignment: 8,
                    base_channels: 64,
                    groups: 3,
                    full_blocks: 3,
                    reduced_blocks: 1,
                    full_hidden: 96,
                    reduced_hidden: 64,
                    weight_bytes,
                    checkpoint: checkpoint(),
                }),
                "channels: 3 -> 3|scale: x4|padding: 8 pixels|base channels: 64|groups: 3|\
                 blocks per group: 3 full resolution, 1 reduced resolution|\
                 hidden channels: full 96, reduced 64",
            ),
            (
                ModelFamily::GFISRv2,
                ModelPayload::GFISRv2(GFISRv2Metadata {
                    input_channels,
                    output_channels,
                    scale: 4,
                    base_channels: 48,
                    blocks: 24,
                    hidden_channels: 128,
                    fourier_channels: 30,
                    weight_bytes,
                    checkpoint: checkpoint(),
                }),
                "channels: 3 -> 3|scale: x4|base channels: 48|blocks: 24|hidden channels: 128|\
                 Fourier channels: 30",
            ),
            (
                ModelFamily::SMoSR,
                ModelPayload::SMoSR(SMoSRMetadata {
                    input_channels,
                    output_channels,
                    scale: 2,
                    reflection_padding: 2,
                    base_channels: 48,
                    first_blocks: 2,
                    middle_blocks: 3,
                    end_blocks: 1,
                    weight_bytes,
                    checkpoint: checkpoint(),
                }),
                "channels: 3 -> 3|scale: x2|base channels: 48|blocks: 2 + 3 + 1|\
                 reflection padding: 2 pixels",
            ),
            (
                ModelFamily::FiGSR,
                ModelPayload::FiGSR(FiGSRMetadata {
                    input_channels,
                    output_channels,
                    scale: 2,
                    reflection_padding: 4,
                    alignment: 2,
                    base_channels: 32,
                    blocks_per_group: 12,
                    hidden_channels: 80,
                    fourier_channels: 8,
                    square_kernel: 13,
                    band_kernel: 17,
                    weight_bytes,
                    checkpoint: checkpoint(),
                }),
                "channels: 3 -> 3|scale: x2|padding: 2 pixels|base channels: 32|\
                 blocks: 2 groups of 12|hidden channels: 80|Fourier channels: 8|\
                 spatial kernels: 13x13 and 1x17|reflection padding: 4 pixels",
            ),
            (
                ModelFamily::MoSR,
                ModelPayload::MoSR(MoSRMetadata {
                    input_channels,
                    output_channels,
                    scale: 4,
                    blocks: 6,
                    dim: 64,
                    hidden: 128,
                    kernel_size: 3,
                    upsampler: "dys".into(),
                    dysample_groups: 4,
                    flags: 0,
                    weight_bytes,
                    checkpoint: checkpoint(),
                }),
                "channels: 3 -> 3|scale: x4|blocks: 6|dim: 64|hidden channels: 128|\
                 depthwise kernels: 3x3|upsampler: dys with 4 DySample groups per axis",
            ),
            (
                ModelFamily::ESRGAN,
                ModelPayload::ESRGAN(EsrganMetadata {
                    input_channels,
                    output_channels,
                    scale: 2,
                    shuffle_factor: 2,
                    num_blocks: 23,
                    num_filters: 64,
                    growth_channels: 32,
                    upsample_stages: 2,
                    flags: 0,
                    weight_bytes,
                    checkpoint: checkpoint(),
                }),
                "channels: 3 -> 3|scale: x2|RRDB blocks: 23|filters: 64|growth channels: 32|\
                 upsample stages: 2|unshuffle: 2x",
            ),
            (
                ModelFamily::DAT2,
                ModelPayload::Dat2(Dat2Metadata {
                    input_channels,
                    output_channels,
                    scale: 4,
                    embed_dim: 180,
                    residual_groups: 6,
                    depth: 6,
                    heads: 6,
                    split_h: 8,
                    split_w: 32,
                    hidden_channels: 128,
                    feature_channels: 64,
                    weight_bytes,
                    checkpoint: checkpoint(),
                }),
                "channels: 3 -> 3|scale: x4|embed dim: 180|blocks: 6 groups x 6|heads: 6|\
                 split: 8x32|hidden channels: 128|feature channels: 64",
            ),
            (
                ModelFamily::SPAN,
                ModelPayload::Span(SpanMetadata {
                    input_channels,
                    output_channels,
                    scale: 2,
                    base_channels: 48,
                    blocks: 6,
                    weight_bytes,
                    checkpoint: checkpoint(),
                }),
                "channels: 3 -> 3|scale: x2|base channels: 48|blocks: 6",
            ),
            (
                ModelFamily::FDAT,
                ModelPayload::Fdat(FdatMetadata {
                    layout: FdatLayoutSpec {
                        scale: 2,
                        unshuffle: 2,
                        embed_dim: 108,
                        heads: 4,
                        groups: 3,
                        depth: 2,
                        ffn_dim: 216,
                        aim_dim: 108,
                    },
                    weight_bytes,
                    checkpoint: checkpoint(),
                }),
                "channels: 3 -> 3|scale: x2|unshuffle: 2x|embed dim: 108|blocks: 3 groups x 2|\
                 heads: 4|ffn dim: 216|aim dim: 108",
            ),
        ];
        for (family, payload, expected) in families {
            let found = lines(&info(family, Some(payload)));
            // The header is checked above. GateRV2 can be without a checkpoint.
            let end = if family == ModelFamily::GateRV2 { 1 } else { 2 };
            assert_eq!(
                found[7..found.len() - end].join("|"),
                expected,
                "{family:?}"
            );
        }
    }

    #[test]
    fn a_package_without_a_payload_says_why() {
        let mut package = info(ModelFamily::GateRV3, None);
        package.family = 99;
        package.family_name = None;
        package.problems = vec!["Kernel family 99 is not supported by this build".into()];
        let found = lines(&package);
        assert_eq!(found[1], "family: unknown, number 99");
        assert_eq!(found[3], "state: unsupported");
        assert_eq!(
            found[7..],
            ["problem: Kernel family 99 is not supported by this build"]
        );
    }

    #[test]
    fn sizes_have_the_exact_count() {
        assert_eq!(size(999), "999 bytes");
        assert_eq!(size(1023), "1,023 bytes");
        assert_eq!(size(1_234_567), "1.18 MiB (1,234,567 bytes)");
        assert_eq!(size(1 << 30), "1.00 GiB (1,073,741,824 bytes)");
    }
}
