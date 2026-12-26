//! The largest tiles that a page fits in the free VRAM.
//!
//! The runtime has this estimate only in its Python binding, as `estimate_tiled_memory` and
//! `fit_tile_size`, from which it is ported. Compare the two again when the pin moves.

use pemulih_gambar_common::model::IoDesc;
use pemulih_gambar_common::{CommonError, PlanTilesInput, TilingConstraints, plan_tiles};
use pemulih_gambar_rt::{Backend, OverlapMethod, Shape, TileLayout, TilingOptions};

/// The tile sizes above the given one that are tried, the largest first.
const CANDIDATES: [u32; 2] = [1024, 768];

/// What the estimate has to know about an open model.
pub(crate) struct Model {
    pub scale: u32,
    pub context: u32,
    /// Of the input and of the output.
    pub channels: [u32; 2],
    pub constraints: TilingConstraints,
    pub backend: Backend,
}

/// The first candidate that fits, or `tile_size`. `memory` says for a tile size how many bytes it
/// needs, and how much VRAM is free and how much there is.
pub(crate) fn largest(
    tile_size: u32,
    mut memory: impl FnMut(u32) -> Option<(u64, u64, u64)>,
) -> u32 {
    let fits = |&tile: &u32| {
        // An eighth of the VRAM is left to whatever else wants it.
        memory(tile).is_some_and(|(needed, free, total)| needed <= free.saturating_sub(total / 8))
    };
    CANDIDATES
        .into_iter()
        .filter(|&tile| tile > tile_size)
        .find(fits)
        .unwrap_or(tile_size)
}

/// The bytes that a page takes on top of the weights, or `None` if it cannot be cut into these
/// tiles. `buffers` gets the shape of the tiles and gives what the runtime estimates for it.
pub(crate) fn needed(
    model: &Model,
    (width, height): (u32, u32),
    tiling: &TilingOptions,
    variable: bool,
    describe: impl Fn(Shape) -> Option<IoDesc>,
    buffers: impl FnOnce(Shape) -> Option<[u64; 4]>,
) -> Option<u64> {
    let Model { scale, context, .. } = *model;
    let (tile, batch) = (tiling.tile_size, tiling.batch_size);
    let linear = tiling.overlap_method == OverlapMethod::Linear;
    let side = width.max(height).max(tile).checked_mul(scale);
    if width.min(height).min(tile).min(batch).min(scale) == 0
        || side.is_none_or(|side| i32::try_from(side).is_err())
        || context > (tile - 1) / 2
        || (context != 0 && scale != 1)
        || (linear && tiling.overlap >= tile - 2 * context)
    {
        return None;
    }
    let overlap = if linear {
        tiling.overlap
    } else {
        tiling.overlap.min((tile - 2 * context) / 2)
    };
    let int = |value: u32| i32::try_from(value).ok();
    let (context_i, scale_i, overlap_i) = (int(context)?, int(scale)?, int(overlap)?);
    let even = tiling.layout != TileLayout::Default;
    let plan = plan_tiles(
        &PlanTilesInput {
            channels: model.channels[0],
            constraints: model.constraints,
            height: int(height)?,
            width: int(width)?,
            tile: int(tile)?,
            batch: int(batch)?,
            overlap: overlap_i,
            context: context_i,
            scale: scale_i,
            variable: variable || even,
            even,
            align_even: tiling.layout == TileLayout::Even,
        },
        |shape| describe(shape).ok_or_else(|| CommonError::InvalidInput(String::new())),
    )
    .ok()?;
    let shape = plan.groups.first()?.shape;
    let [_, activations, workspace, rgb_io] = buffers(shape)?;

    let [channels, out_channels] = model.channels.map(u64::from);
    let out_width = u64::from(width * scale);
    let out_height = height * scale;
    let pixels = out_width * u64::from(out_height);
    // CUDA writes every page strip by strip, the others only one with overlap.
    let cuda = model.backend == Backend::Cuda;
    let strip = if overlap > 0 || cuda {
        let tile = if even { shape.dimensions[2] } else { tile };
        let core = int(tile)? - 2 * context_i;
        let step = (core - overlap_i).max(1) * scale_i;
        let strip = plan.strip_height(int(out_height)?, core, step, context_i, scale_i);
        u64::try_from(strip.ok()?).ok()?
    } else {
        0
    };
    // The sums and weights that overlapping tiles are blended with.
    let blended = match (overlap, strip) {
        (0, _) => 0,
        (_, 0) => pixels,
        _ => out_width * strip,
    };
    // CUDA keeps the result in a ring of two strips.
    let result_rows = if cuda && strip > 0 {
        u64::from(out_height).min(strip * 2)
    } else {
        u64::from(out_height)
    };
    let largest_input = plan.groups.iter().map(|group| group.io.input.bytes).max();
    let largest_output = plan.groups.iter().map(|group| group.io.output.bytes).max();
    let arena: u64 = [
        u64::from(width) * u64::from(height) * channels,
        largest_input.unwrap_or(0),
        largest_output.unwrap_or(0),
        blended * out_channels * 4,
        blended * 4,
        out_width * result_rows * out_channels,
    ]
    .into_iter()
    .map(|bytes| bytes.next_multiple_of(256))
    .sum();
    Some(activations + workspace + rgb_io + arena)
}

#[cfg(test)]
mod tests {
    use pemulih_gambar_common::model::{Dtype, TensorDesc};

    use super::*;

    /// The tensors of the Vulkan kernels for the ESRGAN of the test package, which is x1.
    fn describe(shape: Shape) -> Option<IoDesc> {
        let [n, _, h, w] = shape.dimensions.map(u64::from);
        let tensor = |name| TensorDesc {
            name,
            shape,
            dtype: Dtype::Float32,
            bytes: 12 * n * h * w,
        };
        Some(IoDesc {
            input: tensor("input"),
            output: tensor("output"),
        })
    }

    /// What the runtime estimated for that model and each tile shape.
    fn buffers(shape: Shape) -> Option<[u64; 4]> {
        let (activations, rgb_io) = match shape.dimensions {
            [1, 3, 912, 640] => (191_447_040, 14_008_320),
            [1, 3, 608, 640] => (127_631_360, 9_338_880),
            [1, 3, 464, 432] => (65_746_944, 4_810_752),
            [4, 3, 928, 656] => (798_703_616, 58_441_728),
            [1, 3, 768, 768] => (193_462_272, 14_155_776),
            [2, 3, 843, 882] => (487_753_056, 35_689_248),
            [1, 3, 912, 704] => (210_591_744, 15_409_152),
            other => panic!("no estimate for {other:?}"),
        };
        Some([101_768, activations, 0, rgb_io])
    }

    fn estimate(
        backend: Backend,
        size: (u32, u32),
        tiling: TilingOptions,
        variable: bool,
    ) -> Option<u64> {
        let model = Model {
            scale: 1,
            context: 0,
            channels: [3, 3],
            constraints: TilingConstraints::default(),
            backend,
        };
        needed(&model, size, &tiling, variable, describe, buffers)
    }

    fn tiling(tile_size: u32, batch_size: u32, overlap: u32, layout: TileLayout) -> TilingOptions {
        TilingOptions {
            tile_size,
            batch_size,
            overlap,
            layout,
            ..TilingOptions::default()
        }
    }

    /// The expected bytes are those of `estimate_tiled_memory` of `pemulih-gambar-rt` 0.2.1, run
    /// with the test package on Vulkan.
    #[test]
    fn a_page_needs_what_the_python_binding_says() {
        use TileLayout::{Default as Plain, Even, FewestEven};
        for (size, options, variable, expected) in [
            ((1280, 1800), tiling(1024, 1, 0, Even), false, 233_287_680),
            ((1280, 1800), tiling(768, 1, 0, Even), false, 160_133_120),
            ((1280, 1800), tiling(512, 1, 0, Even), false, 89_192_448),
            ((1280, 1800), tiling(1024, 4, 32, Even), false, 966_275_072),
            ((1280, 1800), tiling(768, 1, 16, Plain), false, 251_326_464),
            (
                (1700, 2400),
                tiling(1024, 2, 64, FewestEven),
                false,
                627_730_816,
            ),
            ((700, 900), tiling(1024, 1, 0, Plain), true, 245_190_144),
        ] {
            let needed = estimate(Backend::Vulkan, size, options, variable);
            assert_eq!(needed, Some(expected), "{size:?} {options:?}");
        }
    }

    /// CUDA keeps two strips of 464 rows of the result, in place of all 1800.
    #[test]
    fn cuda_keeps_only_a_ring_of_the_result() {
        let options = tiling(512, 1, 0, TileLayout::Even);
        let needed = estimate(Backend::Cuda, (1280, 1800), options, false);
        assert_eq!(needed, Some(89_192_448 - (1800 - 2 * 464) * 1280 * 3));
    }

    #[test]
    fn a_page_that_cannot_be_cut_has_no_estimate() {
        let linear = TilingOptions {
            overlap_method: OverlapMethod::Linear,
            ..tiling(512, 1, 512, TileLayout::Even)
        };
        assert_eq!(estimate(Backend::Cuda, (64, 64), linear, false), None);
        let empty = tiling(512, 1, 0, TileLayout::Even);
        assert_eq!(estimate(Backend::Cuda, (0, 64), empty, false), None);
    }

    #[test]
    fn tiles_grow_as_far_as_the_free_vram_allows() {
        let fit = |tile_size, free, total| {
            largest(tile_size, |tile| {
                let options = tiling(tile, 1, 0, TileLayout::Even);
                let needed = estimate(Backend::Vulkan, (1280, 1800), options, false)?;
                Some((needed, free, total))
            })
        };
        // An eighth of the total is kept free.
        let total = 800_000_000;
        let kept = 100_000_000;
        assert_eq!(fit(512, 233_287_680 + kept, total), 1024);
        assert_eq!(fit(512, 233_287_679 + kept, total), 768);
        assert_eq!(fit(512, 160_133_119 + kept, total), 512);
        assert_eq!(fit(512, 0, total), 512);
        // A GPU that says nothing about its free memory keeps the tile size.
        assert_eq!(fit(512, 0, 0), 512);
        // Only larger tiles are tried.
        assert_eq!(fit(768, total, total), 1024);
        assert_eq!(fit(2048, total, total), 2048);
        assert_eq!(largest(64, |tile| (tile == 768).then_some((1, 2, 2))), 768);
    }
}
