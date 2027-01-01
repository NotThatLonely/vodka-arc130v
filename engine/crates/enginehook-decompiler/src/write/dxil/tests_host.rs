//! Test-only host stub replacing `src/bin/shader_decomp/host.rs`, which was omitted upstream.
use super::super::{Faults, HitPoints, Host, Options, Place, Register, SceneWord, Slot, StartWords, Table, UnknownZero, Waves};
use crate::clean::{Bound, Class, Clean, Resource, Shape};
use crate::savings::Savings;
use crate::write::pc_forms::Forms;

pub(crate) const OPTIONS: Options = Options {
    forms: Forms { divide_by_reciprocal: true },
    waves: Waves { least: 32, most: 64, name_32: true },
    fused_by_name: false,
    gathers_atomics: false,
    masks_same_number: false,
    group_block: None,
    threads_in_quads: false,
    threads_in_line: false,
    quads_in_line: true,
    wave_held: true,
    faults: Faults::NONE,
    savings: Savings::ALL,
};

const LAST_VIEW: u32 = 2_097_151;
const LAST_SAMPLER: u32 = 1023;
const START_WORDS: Register = Register { space: 1, index: 255 };
const HIT_POINTS: Register = Register { space: 1, index: 254 };

#[derive(Clone, Copy)]
pub(crate) struct Engine {
    pub starts_on_16: bool,
    pub whole_tables: bool,
}

impl Default for Engine {
    fn default() -> Self {
        Self { starts_on_16: true, whole_tables: true }
    }
}

impl Engine {
    pub(crate) fn with_samplers(self, _: &Clean) -> Self {
        self
    }
}

impl Host for Engine {
    fn root_constants(&self, slot: u8) -> Register {
        Register { space: 2, index: slot.into() }
    }

    fn hit_points(&self) -> Option<HitPoints> {
        Some(HitPoints { words: HIT_POINTS, deformed: 0, strands: 1 })
    }

    fn unknown_zero(&self) -> Option<UnknownZero> {
        Some(UnknownZero { word: Register { space: 2, index: 0 }, shift: 0 })
    }

    fn place(&self, r: &Resource, chosen: bool) -> Result<Place, &'static str> {
        let off_16 = matches!(r.shape, Shape::Structured { stride } if stride == 0 || !stride.is_multiple_of(16));
        let start = (self.starts_on_16 && off_16)
            .then_some(StartWords { words: START_WORDS, shift: 26, mask: 15 });
        let scene = (r.shape == Shape::Scene).then_some(SceneWord { words: START_WORDS, word: 0xC000_0000 });
        let element = (r.shape == Shape::Structured { stride: 0 })
            .then_some(StartWords { words: START_WORDS, shift: 0, mask: (1 << 26) - 1 });
        match (&r.bound, r.class) {
            (Bound::Root { slot }, _) => Ok(Place::Register(Register { space: 1, index: (*slot).into() })),
            (Bound::Table { slot, dword, .. }, Class::Sampler) => Ok(Place::Slot(Slot {
                table: Some(Table { word: Register { space: 3, index: (*slot).into() }, shift: 5, whole: self.whole_tables }),
                entry: dword / 4,
                last: LAST_SAMPLER,
                start: None,
                scene: None,
                element: None,
            })),
            (Bound::Table { slot, dword, .. }, Class::Constants) if !chosen => {
                Ok(Place::Register(Register { space: 0x100 + u32::from(*slot), index: dword / 8 }))
            }
            (Bound::Table { slot, dword, .. }, _) => Ok(Place::Slot(Slot {
                table: Some(Table { word: Register { space: 3, index: (*slot).into() }, shift: 5, whole: self.whole_tables }),
                entry: dword / 8,
                last: LAST_VIEW,
                start,
                scene,
                element,
            })),
            (Bound::Heap, Class::Sampler) => Ok(Place::Slot(Slot { table: None, entry: 0, last: LAST_SAMPLER, start: None, scene: None, element: None })),
            (Bound::Heap, _) => Ok(Place::Slot(Slot { table: None, entry: 0, last: LAST_VIEW, start: None, scene, element })),
            (Bound::Fixed(_), _) => Ok(Place::Slot(Slot { table: None, entry: 0, last: LAST_SAMPLER, start: None, scene: None, element: None })),
            (Bound::Held(_), _) => Err("a resource held in the program"),
        }
    }
}
