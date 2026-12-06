//! Retail 104319 Hero Gallery NPC preview policy and roster allowlist stub
//! builder.
//!
//! Mirrors `relay/gallery_preview_policy.h` and `relay/gallery_roster.h` 1:1,
//! verified against `fixtures/behavior/gallery-preview-policy-v1.json`.

use std::ptr;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResourceRule {
    pub hero: u64,
    pub preview: u64,
    pub display: u64,
}

/// Only the non-playable heroes whose authored preview model differs from their body.
pub const RESOURCE_RULES: [ResourceRule; 14] = [
    ResourceRule {
        hero: 0x02E0_0000_0000_016B,
        preview: 0x0400_0000_0000_0C5E,
        display: 0x0400_0000_0000_1403,
    },
    ResourceRule {
        hero: 0x02E0_0000_0000_016C,
        preview: 0x0400_0000_0000_0C5E,
        display: 0x0400_0000_0000_143E,
    },
    ResourceRule {
        hero: 0x02E0_0000_0000_016D,
        preview: 0x0400_0000_0000_0C5E,
        display: 0x0400_0000_0000_146E,
    },
    ResourceRule {
        hero: 0x02E0_0000_0000_016E,
        preview: 0x0400_0000_0000_0C5E,
        display: 0x0400_0000_0000_14ED,
    },
    ResourceRule {
        hero: 0x02E0_0000_0000_016F,
        preview: 0x0400_0000_0000_0C5E,
        display: 0x0400_0000_0000_14A9,
    },
    ResourceRule {
        hero: 0x02E0_0000_0000_0170,
        preview: 0x0400_0000_0000_0C5E,
        display: 0x0400_0000_0000_14D2,
    },
    ResourceRule {
        hero: 0x02E0_0000_0000_0171,
        preview: 0x0400_0000_0000_0C5E,
        display: 0x0400_0000_0000_14D2,
    },
    ResourceRule {
        hero: 0x02E0_0000_0000_0172,
        preview: 0x0400_0000_0000_0C5E,
        display: 0x0400_0000_0000_14D2,
    },
    ResourceRule {
        hero: 0x02E0_0000_0000_0175,
        preview: 0x0400_0000_0000_021B,
        display: 0x0400_0000_0000_16BE,
    },
    ResourceRule {
        hero: 0x02E0_0000_0000_0176,
        preview: 0x0400_0000_0000_021B,
        display: 0x0400_0000_0000_16D6,
    },
    ResourceRule {
        hero: 0x02E0_0000_0000_0177,
        preview: 0x0400_0000_0000_021B,
        display: 0x0400_0000_0000_171C,
    },
    ResourceRule {
        hero: 0x02E0_0000_0000_01C7,
        preview: 0x0400_0000_0000_1AD1,
        display: 0x0400_0000_0000_1FDA,
    },
    ResourceRule {
        hero: 0x02E0_0000_0000_01F9,
        preview: 0x0400_0000_0000_1AD1,
        display: 0x0400_0000_0000_22D7,
    },
    ResourceRule {
        hero: 0x02E0_0000_0000_021D,
        preview: 0x0400_0000_0000_2474,
        display: 0x0400_0000_0000_25C3,
    },
];

pub const fn select_resource(hero: u64, playable: bool, preview: u64, gameplay: u64) -> u64 {
    if !playable {
        let mut i = 0;
        while i < RESOURCE_RULES.len() {
            let rule = RESOURCE_RULES[i];
            if hero == rule.hero && preview == rule.preview && gameplay == rule.display {
                return rule.display;
            }
            i += 1;
        }
    }
    preview
}

pub const fn needs_display_filter(resource: u64) -> bool {
    let mut i = 0;
    while i < RESOURCE_RULES.len() {
        if RESOURCE_RULES[i].display == resource {
            return true;
        }
        i += 1;
    }
    false
}

/// 104319's native component index table `F525E0`.
pub const MODEL_COMPONENT: u8 = 4;
pub const LOCAL_IDLE_COMPONENT: u8 = 42;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BuilderEntry {
    pub index: u8,
    pub padding: [u8; 7],
    pub definition: usize,
    pub extra: [usize; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DisplayBuilder {
    pub vtable: usize,
    pub entries: [BuilderEntry; 256],
    pub component_mask: [u32; 8],
    pub cursor: u32,
    pub padding: u32,
    pub first_child: *mut DisplayBuilder,
    pub next_sibling: *mut DisplayBuilder,
}

impl Default for DisplayBuilder {
    fn default() -> Self {
        Self {
            vtable: 0,
            entries: [BuilderEntry::default(); 256],
            component_mask: [0; 8],
            cursor: 0,
            padding: 0,
            first_child: ptr::null_mut(),
            next_sibling: ptr::null_mut(),
        }
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<usize>() == 8);
    assert!(std::mem::size_of::<BuilderEntry>() == 0x20);
    assert!(std::mem::offset_of!(DisplayBuilder, component_mask) == 0x2008);
    assert!(std::mem::offset_of!(DisplayBuilder, first_child) == 0x2030);
    assert!(std::mem::offset_of!(DisplayBuilder, next_sibling) == 0x2038);
};

/// Validate the entire owned child tree before changing any entries.
///
/// # Safety
/// Every non-null `first_child` and `next_sibling` pointer reachable from `root`
/// must point to a valid, exclusively mutable `DisplayBuilder`.
#[allow(unsafe_code)]
pub unsafe fn retain_display_components(root: *mut DisplayBuilder, absent_index: u8) -> bool {
    if root.is_null() {
        return false;
    }
    let mut nodes: [*mut DisplayBuilder; 64] = [ptr::null_mut(); 64];
    nodes[0] = root;
    let mut count = 1usize;
    let mut current = 0usize;
    while current < count {
        // SAFETY: caller guarantees reachable child/sibling pointers are valid.
        let mut child = unsafe { (*nodes[current]).first_child };
        while !child.is_null() {
            if count == 64 {
                return false;
            }
            for existing in &nodes[..count] {
                if *existing == child {
                    return false;
                }
            }
            nodes[count] = child;
            count += 1;
            // SAFETY: caller guarantees reachable sibling pointers are valid.
            child = unsafe { (*child).next_sibling };
        }
        current += 1;
    }
    for &node in &nodes[..count] {
        // SAFETY: validated acyclic list of distinct builders.
        let builder = unsafe { &mut *node };
        builder.component_mask = [0; 8];
        for (i, entry) in builder.entries.iter_mut().enumerate() {
            let keep = (i == usize::from(MODEL_COMPONENT)
                || i == usize::from(LOCAL_IDLE_COMPONENT))
                && usize::from(entry.index) == i;
            if keep {
                builder.component_mask[i / 32] |= 1u32 << (i % 32);
            } else {
                *entry = BuilderEntry {
                    index: absent_index,
                    ..BuilderEntry::default()
                };
            }
        }
    }
    true
}

/// x64 machine-code stub generator for the 104319 Hero Gallery NPC roster
/// allowlist (`relay/gallery_roster.h`).
pub mod gallery_roster {
    pub const BRANCH_RVA: usize = 0x7F11F0;
    pub const GRID_CALL_RVA: usize = 0xA7E1C0;
    pub const ROWS_CALL_RVA: usize = 0xA7EDA2;
    pub const HERO_TYPE: u64 = 0x02E0_0000_0000_0000;

    pub const NPC_INDICES: [u16; 23] = [
        0x16B, 0x16C, 0x16D, 0x16E, 0x16F, 0x170, 0x171, 0x172, 0x173, 0x175, 0x176, 0x177, 0x178,
        0x179, 0x17C, 0x1AC, 0x1B8, 0x1BA, 0x1BB, 0x1C7, 0x1CE, 0x1F9, 0x21D,
    ];

    pub const INSTRUCTIONS: [u8; 94] = [
        0x0F, 0x85, 0, 0, 0, 0, // jne accept (already playable)
        0x4C, 0x8B, 0x5C, 0x24, 0x28, // mov r11, [rsp+28h]
        0x4C, 0x8D, 0x15, 0, 0, 0, 0, // lea r10, [rip+grid_return]
        0x4D, 0x39, 0xD3, // cmp r11, r10
        0x0F, 0x84, 0, 0, 0, 0, // je lookup
        0x4C, 0x8D, 0x15, 0, 0, 0, 0, // lea r10, [rip+rows_return]
        0x4D, 0x39, 0xD3, // cmp r11, r10
        0x0F, 0x85, 0, 0, 0, 0, // jne skip
        0x4C, 0x8B, 0x15, 0, 0, 0, 0, // lookup: mov r10, [rip+roster]
        0x4D, 0x8B, 0x14, 0x1A, // mov r10, [r10+rbx]
        0x48, 0x8D, 0x0D, 0, 0, 0, 0, // lea rcx, [rip+allowlist]
        0x41, 0xBB, 23, 0, 0, 0, // mov r11d, allowlist length
        0x4C, 0x39, 0x11, // next: cmp [rcx], r10
        0x0F, 0x84, 0, 0, 0, 0, // je accept (allowlisted)
        0x48, 0x83, 0xC1, 0x08, // add rcx, 8
        0x41, 0xFF, 0xCB, // dec r11d
        0x0F, 0x85, 0, 0, 0, 0, // jne next
        0xE9, 0, 0, 0, 0, // jmp skip
    ];

    pub const CODE_SIZE: usize = INSTRUCTIONS.len() + NPC_INDICES.len() * 8;

    pub fn rel32(output: &mut [u8], origin: usize, target: usize) {
        let displacement = (target as i64 - (origin as i64 + 4)) as i32;
        output[..4].copy_from_slice(&displacement.to_le_bytes());
    }

    pub fn write_code(output: &mut [u8; CODE_SIZE], base: usize, code_address: usize) {
        output[..INSTRUCTIONS.len()].copy_from_slice(&INSTRUCTIONS);
        let fixups: [(usize, usize); 10] = [
            (2, base + 0x7F11F6),
            (14, base + GRID_CALL_RVA + 5),
            (23, code_address + 43),
            (30, base + ROWS_CALL_RVA + 5),
            (39, base + 0x7F1272),
            (46, base + 0x2F5E4A8),
            (57, code_address + INSTRUCTIONS.len()),
            (72, base + 0x7F11F6),
            (85, code_address + 67),
            (90, base + 0x7F1272),
        ];
        for (offset, target) in fixups {
            rel32(&mut output[offset..], code_address + offset, target);
        }
        let mut offset = INSTRUCTIONS.len();
        for index in NPC_INDICES {
            let guid = HERO_TYPE | u64::from(index);
            output[offset..offset + 8].copy_from_slice(&guid.to_le_bytes());
            offset += 8;
        }
    }
}
