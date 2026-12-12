//! Rune emits box shadows before effect slots. CSS clips outer shadows out of the box
//! and paints inset shadows over its filtered background.
use rune::render::{Instance, KIND_INSET, KIND_LAYER, KIND_LAYER_END, KIND_SHADOW, NO_CLIP};
use std::borrow::Cow;

pub(super) fn css_shadows<'a>(instances: &'a [Instance], marks: &[u32]) -> Cow<'a, [Instance]> {
    let mut output = Cow::Borrowed(instances);
    // Rune enables per-instance nearest-node marks whenever a compositor is attached.
    // Without ownership information, do not guess that a neighbour's shadow is ours.
    if marks.len() != instances.len() {
        return output;
    }
    for (at, slot) in instances.iter().enumerate() {
        if !super::is_slot(slot) {
            continue;
        }
        let mark = super::mark_of(slot);
        let mut first = at;
        // The effect is before this node's children. Everything in its own preceding
        // paint block has this nearest marked node; preceding siblings have another mark.
        while first > 0 && marks[first - 1] == mark {
            first -= 1;
        }
        for (index, shadow) in instances.iter().enumerate().take(at).skip(first) {
            // A positive uv.z already has a hole. Negative uv.z is Rune's shadow-band
            // optimization, which already excludes the solid caster's interior.
            if shadow.params[1] != KIND_SHADOW || shadow.uv[2] != 0.0 {
                continue;
            }
            let shadow = &mut output.to_mut()[index];
            shadow.uv = [
                slot.rect[0] - shadow.rect[0],
                slot.rect[1] - shadow.rect[1],
                slot.rect[2],
                slot.rect[3],
            ];
            shadow.radii[3] = slot.radii[1];
        }
        // Rune wraps a partially opaque slot in exactly three layer records. Its own
        // insets are contiguous just before the slot or wrapper, after any native surface.
        let faded = at > first
            && instances[at - 1].params[1] == KIND_LAYER
            && instances[at - 1].fill[3] > 0.0
            && marks.get(at + 1) == Some(&mark)
            && instances[at + 1].params[1] == KIND_LAYER_END;
        let start = at - usize::from(faded);
        let mut inset_start = start;
        while inset_start > first {
            let inset = &instances[inset_start - 1];
            if inset.params[1] != KIND_INSET || inset.rect != slot.rect || inset.radii != slot.radii
            {
                break;
            }
            inset_start -= 1;
        }
        if inset_start < start {
            // Keep the stream length, the existing layer boundaries relative to outside
            // content, and all child positions. Only these owned records change order.
            let block = &mut output.to_mut()[inset_start..=at];
            block.rotate_left(start - inset_start);
            if faded {
                let opacity = block[0].fill[3];
                for inset in &mut block[2..] {
                    // Inside the slot's layer, clip and opacity apply on its composite.
                    inset.fill = inset.fill.map(|channel| channel / opacity);
                    inset.clip = NO_CLIP;
                    inset.fade = [0; 4];
                }
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::liquid::{Weight, mark};
    use bytemuck::Zeroable;
    use rune::render::{KIND_EFFECT, LayerSpec};

    #[test]
    fn shadows_only_change_the_owning_nodes_records() {
        let own = mark(1, Weight::Panel);
        let neighbour = mark(2, Weight::Panel);
        let shadow = Instance {
            rect: [8.0, 8.0, 104.0, 104.0],
            params: [0.0, KIND_SHADOW, 4.0, 1.0],
            ..Instance::zeroed()
        };
        let inset = Instance {
            rect: [10.0, 10.0, 100.0, 100.0],
            radii: [12.0; 4],
            params: [0.0, KIND_INSET, 4.0, 1.0],
            ..Instance::zeroed()
        };
        let slot = Instance {
            rect: [10.0, 10.0, 100.0, 100.0],
            radii: [12.0; 4],
            params: [1.0, KIND_EFFECT, 0.0, 1.0],
            border: [(own & 0xffff) as f32, (own >> 16) as f32, 0.0, 0.0],
            ..Instance::zeroed()
        };
        let input = [shadow, shadow, inset, slot, shadow];
        let output = css_shadows(&input, &[neighbour, own, own, own, own]);
        assert_eq!(output.len(), input.len());
        assert_eq!(
            output.iter().map(|i| i.params[1]).collect::<Vec<_>>(),
            [
                KIND_SHADOW,
                KIND_SHADOW,
                KIND_EFFECT,
                KIND_INSET,
                KIND_SHADOW
            ]
        );
        assert_eq!(output[1].uv, [2.0, 2.0, 100.0, 100.0]);
        assert_eq!(output[1].radii[3], 12.0);
        assert_eq!(
            output[0].uv, [0.0; 4],
            "neighbour belongs to a different node"
        );
        assert_eq!(
            output[4].uv, [0.0; 4],
            "inherited-mark child is after the parent's effect"
        );
        assert_eq!(input[1].uv, [0.0; 4], "Runtime instances are not mutated");
        let unknown = css_shadows(&input, &[]);
        assert!(
            std::ptr::eq(unknown.as_ptr(), input.as_ptr()),
            "no ownership means no guess/copy"
        );
    }

    #[test]
    fn the_faded_slots_layer_applies_opacity_and_clip_once_to_its_insets() {
        let own = mark(1, Weight::Panel);
        let rect = [10.0, 10.0, 100.0, 100.0];
        let clip = [20.0, 20.0, 80.0, 80.0];
        let inset = Instance {
            rect,
            fill: [0.1, 0.0, 0.0, 0.2],
            params: [0.0, KIND_INSET, 0.0, 1.0],
            clip,
            fade: [1, 2, 3, 4],
            ..Instance::zeroed()
        };
        let layer = Instance::begin_layer(
            rect,
            clip,
            LayerSpec {
                opacity: 0.5,
                ..LayerSpec::default()
            },
        );
        let slot = Instance {
            rect,
            params: [1.0, KIND_EFFECT, 0.0, 1.0],
            border: [(own & 0xffff) as f32, (own >> 16) as f32, 0.0, 0.0],
            clip: NO_CLIP,
            ..Instance::zeroed()
        };
        let input = [inset, layer, slot, Instance::end_layer()];
        let output = css_shadows(&input, &[own; 4]);
        assert_eq!(
            output.iter().map(|i| i.params[1]).collect::<Vec<_>>(),
            [KIND_LAYER, KIND_EFFECT, KIND_INSET, KIND_LAYER_END]
        );
        assert_eq!(output[0].clip, clip);
        assert_eq!(output[0].fill[3], 0.5);
        assert_eq!(output[2].fill, [0.2, 0.0, 0.0, 0.4]);
        assert_eq!(output[2].clip, NO_CLIP);
        assert_eq!(output[2].fade, [0; 4]);
    }
}
