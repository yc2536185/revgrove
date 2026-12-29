//! Local identicons for visible author cells. The painter receives only the
//! four tile masks and the accent positions.
use super::*;

pub(super) const SIDE: u16 = 16;

// Each quarter of the icon contains a pair of squares or a small elbow.
// Every choice keeps both ink and negative space, even in a single color.
const PAIRS: [u8; 6] = [0b0011, 0b0101, 0b0110, 0b1001, 0b1010, 0b1100];
const ELBOWS: [u8; 4] = [0b0111, 0b1011, 0b1101, 0b1110];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Pattern {
    tiles: [u8; 4],
    accents: u8,
}

impl Pattern {
    pub(super) fn for_author(author: &str, email: &str) -> Option<Self> {
        let email = email.trim();
        let by_name = email.is_empty();
        let key = if by_name { author.trim() } else { email };
        if key.is_empty() {
            return None;
        }

        // Mix Unicode scalars with fixed constants. Keep email and name
        // namespaces separate and avoid allocating a folded email per paint.
        let mut seed = 0xcbf2_9ce4_8422_2325_u64 ^ u64::from(by_name);
        let mix = |ch: char| {
            seed = (seed ^ ch as u64).wrapping_mul(0x0100_0000_01b3);
        };
        if by_name {
            key.chars().for_each(mix);
        } else {
            key.chars().flat_map(char::to_lowercase).for_each(mix);
        }

        let mut choices = (seed ^ (seed >> 32)) as u32;
        let tiles = std::array::from_fn(|_| {
            let digit = (choices % 10) as usize;
            choices /= 10;
            if digit < PAIRS.len() {
                PAIRS[digit]
            } else {
                ELBOWS[digit - PAIRS.len()]
            }
        });
        Some(Self {
            tiles,
            accents: PAIRS[choices as usize % PAIRS.len()],
        })
    }

    pub(super) fn element(self, index: usize, p: Colors) -> Stateful<Div> {
        let id: ElementId = ("history-author-icon", index).into();
        probe::instrument(div().id(id.clone()), &id)
            .relative()
            .size(px(f32::from(SIDE)))
            .flex_shrink_0()
            .rounded(px(3.))
            .bg(rgb(p.panel))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, _| {
                        // Two 6px quarters, a 2px central gap and a 1px inset.
                        // Use the theme's text and accent inks in all modes.
                        let axis = |quarter: usize, tile: usize| {
                            px((1 + 8 * (quarter % 2) + 3 * (tile % 2)) as f32)
                        };
                        for (q, mask) in self.tiles.into_iter().enumerate() {
                            let ink = if self.accents & (1 << q) == 0 {
                                p.text
                            } else {
                                p.accent
                            };
                            for tile in 0..4 {
                                if mask & (1 << tile) != 0 {
                                    let at =
                                        bounds.origin + point(axis(q, tile), axis(q / 2, tile / 2));
                                    w.paint_quad(fill(
                                        Bounds::new(at, size(px(3.), px(3.))),
                                        rgb(ink),
                                    ));
                                }
                            }
                        }
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::Pattern;

    #[test]
    fn same_email_ignores_display_name_surrounding_spaces_and_case() {
        let first = Pattern::for_author("甲", "  DEV@Example.Invalid\t").unwrap();
        assert_eq!(
            Some(first),
            Pattern::for_author("乙", "dev@example.invalid")
        );
        assert_eq!(Some(first), Pattern::for_author("", "dev@example.invalid"));
        assert_ne!(
            Some(first),
            Pattern::for_author("甲", "other@example.invalid")
        );
    }

    #[test]
    fn unicode_email_handles_case_expansion_without_losing_the_domain() {
        let key = Pattern::for_author("开发者", "İ@例子.测试").unwrap();
        assert_eq!(Some(key), Pattern::for_author("", "i\u{307}@例子.测试"));
        assert_ne!(Some(key), Pattern::for_author("", "i\u{307}@示例.测试"));
    }

    #[test]
    fn missing_email_uses_trimmed_name_or_skips_a_blank_identity() {
        let name = Pattern::for_author("  王小明　", " \n").unwrap();
        assert_eq!(Some(name), Pattern::for_author("王小明", ""));
        assert_ne!(Some(name), Pattern::for_author("王小青", ""));
        assert_ne!(Some(name), Pattern::for_author("", "王小明"));
        assert!(Pattern::for_author(" \t", "　").is_none());
    }

    #[test]
    fn every_quarter_has_ink_and_space_without_relying_on_color() {
        for name in ["李", "Ø", "🪴", "dev", "équipe"] {
            let pattern = Pattern::for_author(name, "").unwrap();
            assert_eq!(pattern.accents.count_ones(), 2);
            for mask in pattern.tiles {
                assert!(mask < 16 && matches!(mask.count_ones(), 2 | 3));
            }
        }
    }
}
