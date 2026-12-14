//! The offline checker: every checksum, every block pointer, the
//! free-space accounting and the reachable tree, without writing anything.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::*;

/// One finding of the checker. `kind` is a short stable category.
#[derive(Clone, Debug)]
pub struct Issue {
    pub kind: &'static str,
    pub block: u32,
    pub ino: u32,
    pub detail: String,
}

pub(crate) fn issue(
    issues: &mut Vec<Issue>,
    kind: &'static str,
    block: u32,
    ino: u32,
    detail: String,
) {
    if issues.len() < 64 {
        issues.push(Issue {
            kind,
            block,
            ino,
            detail,
        });
    }
}

/// Result of walking the filesystem and checking every checksum, every block
/// pointer and the free-space accounting.
#[derive(Clone, Debug)]
pub struct CheckReport {
    pub slot_a: Option<Superblock>,
    pub slot_b: Option<Superblock>,
    pub active_slot: u8,
    pub generation: u32,
    pub recovered_from_previous: bool,
    pub total_blocks: u32,
    pub blocks_used_by_metadata: u32,
    pub blocks_used_by_data: u32,
    pub blocks_free_declared: u32,
    pub blocks_free_in_bitmap: u32,
    pub inodes_used: u32,
    pub reachable_inodes: u32,
    pub files: u32,
    pub dirs: u32,
    pub max_depth: u32,
    pub issues: Vec<Issue>,
}

impl CheckReport {
    pub(crate) fn empty() -> Self {
        Self {
            slot_a: None,
            slot_b: None,
            active_slot: 0,
            generation: 0,
            recovered_from_previous: false,
            total_blocks: 0,
            blocks_used_by_metadata: 0,
            blocks_used_by_data: 0,
            blocks_free_declared: 0,
            blocks_free_in_bitmap: 0,
            inodes_used: 0,
            reachable_inodes: 0,
            files: 0,
            dirs: 0,
            max_depth: 0,
            issues: Vec::new(),
        }
    }

    /// True when no structural, checksum or accounting problem was found.
    pub fn clean(&self) -> bool {
        self.issues.is_empty() && self.active_slot_valid()
    }

    /// True when the mounted generation itself is sound and the only findings
    /// are damaged superblock slots that an interrupted commit left behind.
    /// Such a slot is replaced by the next commit and does not affect the data
    /// that mount selected.
    pub fn consistent(&self) -> bool {
        self.active_slot_valid()
            && self
                .issues
                .iter()
                .all(|issue| issue.kind.starts_with("superblock slot "))
    }

    fn active_slot_valid(&self) -> bool {
        match self.active_slot {
            0 => self.slot_a.is_some(),
            _ => self.slot_b.is_some(),
        }
    }
}

pub(crate) struct Analysis {
    pub(crate) issues: Vec<Issue>,
    pub(crate) inodes_used: u32,
    pub(crate) reachable_inodes: u32,
    pub(crate) files: u32,
    pub(crate) dirs: u32,
    pub(crate) max_depth: u32,
    pub(crate) blocks_used_by_metadata: u32,
    pub(crate) blocks_used_by_data: u32,
    pub(crate) blocks_free_in_bitmap: u32,
}

pub(crate) fn analyze(snapshot: &Snapshot, total_blocks: u32) -> Analysis {
    let mut issues: Vec<Issue> = Vec::new();
    let mut used = vec![false; total_blocks as usize];
    let mut block = 0u32;
    while block < DATA_FIRST_BLOCK && block < total_blocks {
        used[block as usize] = true;
        block += 1;
    }

    // Every inode must be structurally valid and must not claim the same
    // block twice.
    let mut ino = 0usize;
    while ino < INODE_COUNT {
        let node = &snapshot.inodes[ino];
        if node.is_file() {
            if node.size as usize > MAX_FILE_BYTES {
                issue(
                    &mut issues,
                    "file too large",
                    0,
                    ino as u32,
                    format!("inode {} size {} exceeds 65536 bytes", ino, node.size),
                );
            }
            let expected = blocks_for(node.size as usize);
            let mut held = 0u32;
            let mut index = 0usize;
            while index < MAX_FILE_BLOCKS {
                let pointer = node.pointers[index];
                if index < expected {
                    if pointer >= total_blocks || pointer < DATA_FIRST_BLOCK {
                        issue(
                            &mut issues,
                            "block pointer out of range",
                            pointer,
                            ino as u32,
                            format!("inode {} pointer {} is {}", ino, index, pointer),
                        );
                    } else if used[pointer as usize] {
                        issue(
                            &mut issues,
                            "block claimed twice",
                            pointer,
                            ino as u32,
                            format!("inode {} pointer {} reuses block {}", ino, index, pointer),
                        );
                    } else {
                        used[pointer as usize] = true;
                        held += 1;
                    }
                } else if pointer != NONE {
                    issue(
                        &mut issues,
                        "stray block pointer",
                        pointer,
                        ino as u32,
                        format!("inode {} pointer {} lies beyond the file size", ino, index),
                    );
                }
                index += 1;
            }
            if node.blocks != held {
                issue(
                    &mut issues,
                    "inode block count mismatch",
                    node.blocks,
                    ino as u32,
                    format!("inode {} says {} blocks, {} are linked", ino, node.blocks, held),
                );
            }
        } else if node.is_dir() {
            if node.dir_slot >= DIR_BLOCKS as u32 {
                issue(
                    &mut issues,
                    "directory slot out of range",
                    node.dir_slot,
                    ino as u32,
                    format!("inode {} directory slot {}", ino, node.dir_slot),
                );
            } else if snapshot.dir_used & (1 << node.dir_slot) == 0 {
                issue(
                    &mut issues,
                    "directory slot not allocated",
                    node.dir_slot,
                    ino as u32,
                    format!("inode {} uses unallocated directory slot {}", ino, node.dir_slot),
                );
            }
        }
        ino += 1;
    }

    // Walk from the root. Every reachable entry must name a live inode with
    // the same parent, and the walk must terminate.
    let mut visited = vec![false; INODE_COUNT];
    let mut max_depth = 0u32;
    let mut files = 0u32;
    let mut dirs = 0u32;
    if !snapshot.inodes[0].is_dir() {
        issue(
            &mut issues,
            "root inode missing",
            0,
            0,
            String::from("inode 0 is not a directory"),
        );
    } else {
        visited[0] = true;
        dirs += 1;
        let mut stack: Vec<(u32, u32)> = vec![(0, 0)];
        while let Some((directory, depth)) = stack.pop() {
            if depth > max_depth {
                max_depth = depth;
            }
            let slot = snapshot.inodes[directory as usize].dir_slot;
            if slot >= DIR_BLOCKS as u32 {
                continue;
            }
            let entries = &snapshot.dirs[slot as usize];
            let mut index = 0usize;
            while index < DIR_ENTRIES {
                let entry = &entries[index];
                if entry.kind == 0 {
                    index += 1;
                    continue;
                }
                let name = match entry.name() {
                    Some(name) if name.len() <= DIR_NAME_MAX => name,
                    _ => {
                        issue(
                            &mut issues,
                            "directory entry name invalid",
                            dir_block_number(slot),
                            directory,
                            format!("directory inode {} entry {} has a bad name", directory, index),
                        );
                        index += 1;
                        continue;
                    }
                };
                if entry.ino >= INODE_COUNT as u32 {
                    issue(
                        &mut issues,
                        "directory entry inode out of range",
                        0,
                        directory,
                        format!("entry '{}' names inode {}", name, entry.ino),
                    );
                    index += 1;
                    continue;
                }
                let child = &snapshot.inodes[entry.ino as usize];
                if !child.in_use() {
                    issue(
                        &mut issues,
                        "directory entry names a free inode",
                        0,
                        directory,
                        format!("entry '{}' names free inode {}", name, entry.ino),
                    );
                    index += 1;
                    continue;
                }
                if child.parent != directory {
                    issue(
                        &mut issues,
                        "parent pointer mismatch",
                        0,
                        entry.ino,
                        format!("inode {} parent is {}, reachable from {}", entry.ino, child.parent, directory),
                    );
                }
                let expected_kind = if child.is_dir() { 2u8 } else { 1u8 };
                if entry.kind != expected_kind {
                    issue(
                        &mut issues,
                        "entry type mismatch",
                        0,
                        entry.ino,
                        format!("entry '{}' type {} but inode is kind {}", name, entry.kind, child.kind),
                    );
                }
                if visited[entry.ino as usize] {
                    issue(
                        &mut issues,
                        "inode reachable twice",
                        0,
                        entry.ino,
                        format!("inode {} is linked twice or forms a cycle", entry.ino),
                    );
                } else {
                    visited[entry.ino as usize] = true;
                    if child.is_dir() {
                        dirs += 1;
                        if depth + 1 > MAX_DEPTH {
                            issue(
                                &mut issues,
                                "directory nesting too deep",
                                0,
                                entry.ino,
                                format!("inode {} is deeper than {} levels", entry.ino, MAX_DEPTH),
                            );
                        } else {
                            stack.push((entry.ino, depth + 1));
                        }
                    } else {
                        files += 1;
                    }
                }
                index += 1;
            }
        }
    }

    let mut reachable = 0u32;
    ino = 0;
    while ino < INODE_COUNT {
        let node = &snapshot.inodes[ino];
        if node.in_use() {
            if !visited[ino] {
                issue(
                    &mut issues,
                    "unreachable inode",
                    0,
                    ino as u32,
                    format!("inode {} is in use but not reachable from the root", ino),
                );
            } else {
                reachable += 1;
            }
        }
        ino += 1;
    }

    // Free-space accounting: the bitmap must match exactly what the walk found.
    let mut used_count = 0u32;
    block = 0;
    while block < total_blocks {
        let marked = bitmap_get(&snapshot.bitmap, block);
        if used[block as usize] && !marked {
            issue(
                &mut issues,
                "free-space accounting: used block not marked",
                block,
                0,
                format!("block {} is in use but the bitmap says free", block),
            );
        } else if !used[block as usize] && marked {
            issue(
                &mut issues,
                "free-space accounting: block marked used but unreferenced",
                block,
                0,
                format!("block {} is marked used but nothing references it", block),
            );
        }
        if used[block as usize] {
            used_count += 1;
        }
        block += 1;
    }
    let free_in_bitmap = count_free(&snapshot.bitmap, total_blocks);
    if free_in_bitmap != snapshot.free_blocks {
        issue(
            &mut issues,
            "free-space accounting: free count mismatch",
            0,
            0,
            format!(
                "superblock declares {} free blocks, bitmap counts {}",
                snapshot.free_blocks, free_in_bitmap
            ),
        );
    }
    let used_inodes = count_used_inodes(&snapshot.inodes);
    if used_inodes != snapshot.used_inodes {
        issue(
            &mut issues,
            "inode count mismatch",
            0,
            0,
            format!(
                "metadata header says {} used inodes, table holds {}",
                snapshot.used_inodes, used_inodes
            ),
        );
    }

    Analysis {
        issues,
        inodes_used: used_inodes,
        reachable_inodes: reachable,
        files,
        dirs,
        max_depth,
        blocks_used_by_metadata: DATA_FIRST_BLOCK.min(total_blocks),
        blocks_used_by_data: used_count.saturating_sub(DATA_FIRST_BLOCK.min(total_blocks)),
        blocks_free_in_bitmap: free_in_bitmap,
    }
}

pub(crate) fn blocks_for(size: usize) -> usize {
    if size == 0 {
        0
    } else {
        (size + BLOCK_SIZE - 1) / BLOCK_SIZE
    }
}
