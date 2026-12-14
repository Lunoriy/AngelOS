//! The mounted volume: format, mount, allocation, commit and the file API.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::*;

/// An opened AngelFS volume. Every mutating call writes its data blocks to
/// blocks that the live generation calls free, flushes, writes a complete new
/// metadata snapshot, flushes, and then writes the other superblock slot.
pub struct Volume<D: BlockDevice> {
    dev: D,
    total_blocks: u32,
    generation: u32,
    live_slot: u8,
    inodes: Vec<Inode>,
    dirs: Vec<[DirEntry; DIR_ENTRIES]>,
    bitmap: Vec<u8>,
    dir_used: u32,
    recovered: bool,
    poisoned: bool,
}

impl<D: BlockDevice> Volume<D> {
    /// Format a volume. Both superblock slots are erased and slot 0 is written
    /// with generation 1. Formatting is deliberately destructive and is not a
    /// crash-safe operation; it is the only operation that touches both slots.
    pub fn format(dev: &mut D, total_blocks: u32) -> Result<(), Error> {
        if total_blocks < MIN_BLOCKS || total_blocks > MAX_BLOCKS {
            return Err(Error::InvalidGeometry);
        }
        if dev.sector_count() < total_blocks as u64 * SECTORS_PER_BLOCK {
            return Err(Error::DeviceTooSmall);
        }
        let mut inodes: Vec<Inode> = Vec::with_capacity(INODE_COUNT);
        let mut index = 0usize;
        while index < INODE_COUNT {
            inodes.push(Inode::EMPTY);
            index += 1;
        }
        let root = &mut inodes[0];
        root.mode = 0o755;
        root.kind = KIND_DIR;
        root.uid = 0;
        root.gid = 0;
        root.size = 0;
        root.blocks = 1;
        root.dir_slot = 0;
        root.parent = 0;

        let dirs: Vec<[DirEntry; DIR_ENTRIES]> = vec![[DirEntry::EMPTY; DIR_ENTRIES]; DIR_BLOCKS];
        let mut bitmap = vec![0u8; BLOCK_SIZE - 4];
        let mut block = 0u32;
        while block < DATA_FIRST_BLOCK && block < total_blocks {
            bitmap_set(&mut bitmap, block, true);
            block += 1;
        }

        let mut volume = Volume {
            dev,
            total_blocks,
            generation: 1,
            live_slot: 0,
            inodes,
            dirs,
            bitmap,
            dir_used: 1,
            recovered: false,
            poisoned: false,
        };

        // Write snapshot 0 and superblock slot 0. Slot 1 is cleared so a stale
        // volume with a higher generation cannot win the mount race.
        volume.write_snapshot(0, 1)?;
        let superblock = volume.encode_superblock(0, 1);
        write_block(&mut volume.dev, 0, &superblock)?;
        write_block(&mut volume.dev, 1, &[0u8; BLOCK_SIZE])?;
        volume.dev.flush()?;
        Ok(())
    }

    /// Open a volume. The superblock slot with the highest valid generation is
    /// tried first; if its metadata is damaged the other slot is tried, which
    /// is the state before the interrupted commit.
    pub fn mount(mut dev: D) -> Result<Self, Error> {
        if dev.sector_count() < MIN_BLOCKS as u64 * SECTORS_PER_BLOCK {
            return Err(Error::DeviceTooSmall);
        }
        let block_a = read_block(&mut dev, 0)?;
        let block_b = read_block(&mut dev, 1)?;
        let parsed_a = parse_superblock(&block_a, 0);
        let parsed_b = parse_superblock(&block_b, 1);
        // A slot without the magic was never written (a fresh `format` clears
        // slot B). A slot with the magic but an invalid checksum is damage.
        let damaged_a = parsed_a.is_none() && block_a[0..8] == MAGIC;
        let damaged_b = parsed_b.is_none() && block_b[0..8] == MAGIC;
        let damaged_slots = damaged_a as u32 + damaged_b as u32;
        if parsed_a.is_none() && parsed_b.is_none() {
            if damaged_slots > 0 {
                return Err(Error::Damaged("both superblock slots failed their checksum"));
            }
            return Err(Error::NotAngelFs);
        }

        let mut candidates: [(u8, u32); 2] = [(0, 0); 2];
        let mut count = 0usize;
        if let Some(superblock) = parsed_a {
            candidates[count] = (0, superblock.generation);
            count += 1;
        }
        if let Some(superblock) = parsed_b {
            candidates[count] = (1, superblock.generation);
            count += 1;
        }
        if count == 2 && candidates[1].1 > candidates[0].1 {
            candidates.swap(0, 1);
        }
        let newest_generation = candidates[0].1;

        let mut failure = Error::Damaged("no snapshot could be read");
        let mut chosen: Option<(u8, u32, Snapshot, Analysis)> = None;
        let mut index = 0usize;
        while index < count {
            let (slot, generation) = candidates[index];
            match read_snapshot(&mut dev, slot, generation) {
                Ok(snapshot) => {
                    if snapshot.free_blocks > dev.sector_count() as u32 {
                        failure = Error::Damaged("free block count is impossible");
                        index += 1;
                        continue;
                    }
                    let total_blocks = if slot == 0 {
                        parsed_a.map(|item| item.total_blocks).unwrap_or(0)
                    } else {
                        parsed_b.map(|item| item.total_blocks).unwrap_or(0)
                    };
                    if total_blocks as u64 * SECTORS_PER_BLOCK > dev.sector_count() {
                        failure = Error::DeviceTooSmall;
                        index += 1;
                        continue;
                    }
                    let analysis = analyze(&snapshot, total_blocks);
                    if let Some(first) = analysis.issues.first() {
                        failure = Error::Damaged(first.kind);
                        index += 1;
                        continue;
                    }
                    chosen = Some((slot, generation, snapshot, analysis));
                    break;
                }
                Err(error) => {
                    failure = error;
                }
            }
            index += 1;
        }
        let Some((slot, generation, snapshot, _)) = chosen else {
            return Err(failure);
        };
        let superblock = if slot == 0 {
            parsed_a.unwrap()
        } else {
            parsed_b.unwrap()
        };
        // "Recovered" means the newest pair was not usable: a written slot
        // failed its checksum or the newest snapshot was rejected and the
        // previous generation was used. An unused, never-written slot is not
        // damage and does not set the flag.
        let recovered = damaged_slots > 0 || generation != newest_generation;
        Ok(Volume {
            dev,
            total_blocks: superblock.total_blocks,
            generation,
            live_slot: slot,
            inodes: snapshot.inodes,
            dirs: snapshot.dirs,
            bitmap: snapshot.bitmap,
            dir_used: snapshot.dir_used,
            recovered,
            poisoned: false,
        })
    }

    /// Flush buffered writes. All mutations flush as part of their commit;
    /// `sync` exists for unmount and for callers that want an extra barrier.
    pub fn sync(&mut self) -> Result<(), Error> {
        self.dev.flush()
    }

    pub fn info(&self) -> VolumeInfo {
        VolumeInfo {
            total_blocks: self.total_blocks,
            free_blocks: count_free(&self.bitmap, self.total_blocks),
            used_inodes: count_used_inodes(&self.inodes),
            files: self.count_kind(KIND_FILE),
            dirs: self.count_kind(KIND_DIR),
            generation: self.generation,
            slot: self.live_slot,
            recovered_from_previous: self.recovered,
        }
    }

    fn count_kind(&self, kind: u16) -> u32 {
        let mut count = 0u32;
        for inode in &self.inodes {
            if inode.kind == kind {
                count += 1;
            }
        }
        count
    }

    fn encode_superblock(&self, slot: u8, generation: u32) -> [u8; BLOCK_SIZE] {
        let superblock = Superblock {
            slot,
            generation,
            total_blocks: self.total_blocks,
            free_blocks: count_free(&self.bitmap, self.total_blocks),
            used_inodes: count_used_inodes(&self.inodes),
            meta_blocks: META_BLOCKS,
            inode_count: INODE_COUNT as u32,
            dir_blocks: DIR_BLOCKS as u32,
            data_first_block: DATA_FIRST_BLOCK,
        };
        encode_superblock(&superblock)
    }

    fn write_snapshot(&mut self, slot: u8, generation: u32) -> Result<(), Error> {
        let base = snapshot_base(slot);
        let header = encode_meta_header(
            generation,
            self.dir_used,
            count_free(&self.bitmap, self.total_blocks),
            count_used_inodes(&self.inodes),
        );
        write_block(&mut self.dev, base, &header)?;
        let mut index = 0u32;
        while index < INODE_BLOCKS {
            let block = encode_inode_block(&self.inodes, index as usize);
            write_block(&mut self.dev, base + 1 + index, &block)?;
            index += 1;
        }
        let mut slot_index = 0usize;
        while slot_index < DIR_BLOCKS {
            let block = encode_dir_block(&self.dirs[slot_index]);
            write_block(
                &mut self.dev,
                base + 1 + INODE_BLOCKS + slot_index as u32,
                &block,
            )?;
            slot_index += 1;
        }
        let mut bitmap_block = [0u8; BLOCK_SIZE];
        bitmap_block[..BLOCK_SIZE - 4].copy_from_slice(&self.bitmap);
        set_block_crc(&mut bitmap_block);
        write_block(&mut self.dev, base + META_BLOCKS - 1, &bitmap_block)?;
        self.dev.flush()
    }

    /// Publish the in-memory metadata as a new generation. The snapshot goes to
    /// the region the live superblock does not point at, then the other
    /// superblock slot is written and flushed. This is the only place where a
    /// metadata change becomes visible.
    fn commit(&mut self) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        let target = 1 - self.live_slot;
        let generation = self.generation.wrapping_add(1);
        let result = (|| -> Result<(), Error> {
            self.write_snapshot(target, generation)?;
            let superblock = self.encode_superblock(target, generation);
            write_block(&mut self.dev, target as u32, &superblock)?;
            self.dev.flush()
        })();
        match result {
            Ok(()) => {
                self.live_slot = target;
                self.generation = generation;
                Ok(())
            }
            Err(error) => {
                // The media may hold a partial snapshot. The live superblock
                // still names the old state, so the volume can be remounted;
                // this handle must not issue more writes.
                self.poisoned = true;
                Err(error)
            }
        }
    }

    fn allocate_block(&mut self) -> Result<u32, Error> {
        let mut block = DATA_FIRST_BLOCK;
        while block < self.total_blocks {
            if !bitmap_get(&self.bitmap, block) {
                bitmap_set(&mut self.bitmap, block, true);
                return Ok(block);
            }
            block += 1;
        }
        Err(Error::NoSpace)
    }

    fn release_block(&mut self, block: u32) {
        if block >= DATA_FIRST_BLOCK && block < self.total_blocks {
            bitmap_set(&mut self.bitmap, block, false);
        }
    }

    fn allocate_inode(&mut self, kind: u16, parent: u32) -> Result<u32, Error> {
        let mut ino = 0usize;
        while ino < INODE_COUNT {
            if !self.inodes[ino].in_use() {
                self.inodes[ino] = Inode {
                    mode: 0,
                    kind,
                    uid: 0,
                    gid: 0,
                    size: 0,
                    blocks: 0,
                    dir_slot: NONE,
                    parent,
                    pointers: [NONE; MAX_FILE_BLOCKS],
                };
                return Ok(ino as u32);
            }
            ino += 1;
        }
        Err(Error::TableFull)
    }

    fn allocate_dir_slot(&mut self) -> Result<u32, Error> {
        let mut slot = 0u32;
        while slot < DIR_BLOCKS as u32 {
            if self.dir_used & (1 << slot) == 0 {
                self.dir_used |= 1 << slot;
                self.dirs[slot as usize] = [DirEntry::EMPTY; DIR_ENTRIES];
                return Ok(slot);
            }
            slot += 1;
        }
        Err(Error::TableFull)
    }

    fn dir_slot_of(&self, ino: u32) -> Result<usize, Error> {
        let node = self.inodes.get(ino as usize).ok_or(Error::NotFound)?;
        if !node.is_dir() {
            return Err(Error::NotADirectory);
        }
        if node.dir_slot >= DIR_BLOCKS as u32 {
            return Err(Error::Damaged("directory inode has no block"));
        }
        Ok(node.dir_slot as usize)
    }

    fn lookup(&self, dir_slot: usize, name: &str) -> Option<u32> {
        let entries = self.dirs.get(dir_slot)?;
        for entry in entries {
            if entry.kind != 0 && entry.name() == Some(name) {
                return Some(entry.ino);
            }
        }
        None
    }

    fn insert_entry(&mut self, dir_slot: usize, name: &str, ino: u32, kind: u8) -> Result<(), Error> {
        let bytes = name.as_bytes();
        let entries = self.dirs.get_mut(dir_slot).ok_or(Error::Damaged("directory slot"))?;
        if entries.iter().any(|entry| entry.kind != 0 && entry.name() == Some(name)) {
            return Err(Error::Exists);
        }
        for entry in entries.iter_mut() {
            if entry.kind == 0 {
                entry.ino = ino;
                entry.kind = kind;
                entry.name_len = bytes.len() as u8;
                entry.name = [0; DIR_NAME_MAX];
                entry.name[..bytes.len()].copy_from_slice(bytes);
                return Ok(());
            }
        }
        Err(Error::DirectoryFull)
    }

    fn remove_entry(&mut self, dir_slot: usize, name: &str) -> Result<u32, Error> {
        let entries = self.dirs.get_mut(dir_slot).ok_or(Error::Damaged("directory slot"))?;
        for entry in entries.iter_mut() {
            if entry.kind != 0 && entry.name() == Some(name) {
                let ino = entry.ino;
                *entry = DirEntry::EMPTY;
                return Ok(ino);
            }
        }
        Err(Error::NotFound)
    }

    fn dir_is_empty(&self, dir_slot: usize) -> bool {
        match self.dirs.get(dir_slot) {
            Some(entries) => entries.iter().all(|entry| entry.kind == 0),
            None => false,
        }
    }

    /// Resolve an absolute path to an inode number. `.` and `..` are honoured;
    /// the root's parent is the root.
    pub fn resolve(&self, path: &str) -> Result<u32, Error> {
        if path.len() >= PATH_MAX {
            return Err(Error::InvalidName);
        }
        let mut ino = 0u32;
        let mut depth = 0u32;
        for component in path.split('/') {
            if component.is_empty() || component == "." {
                continue;
            }
            if component == ".." {
                ino = self.inodes[ino as usize].parent;
                continue;
            }
            depth += 1;
            if depth > MAX_DEPTH {
                return Err(Error::InvalidName);
            }
            let slot = self.dir_slot_of(ino)?;
            ino = self.lookup(slot, component).ok_or(Error::NotFound)?;
        }
        Ok(ino)
    }

    fn split_parent(path: &str) -> Result<(&str, &str), Error> {
        if path.len() >= PATH_MAX {
            return Err(Error::InvalidName);
        }
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() {
            return Err(Error::IsADirectory);
        }
        let (parent, name) = match trimmed.rfind('/') {
            Some(0) => ("/", &trimmed[1..]),
            Some(index) => (&trimmed[..index], &trimmed[index + 1..]),
            None => ("/", trimmed),
        };
        if name.is_empty()
            || name.len() > NAME_MAX
            || name == "."
            || name == ".."
            || name.bytes().any(|byte| byte == b'/' || byte == 0)
        {
            return Err(Error::InvalidName);
        }
        Ok((parent, name))
    }

    fn entry_info(&self, ino: u32, name: &str) -> EntryInfo {
        let node = &self.inodes[ino as usize];
        EntryInfo {
            ino,
            parent: node.parent,
            name: String::from(name),
            is_dir: node.is_dir(),
            size: node.size,
            uid: node.uid,
            gid: node.gid,
            mode: node.mode,
        }
    }

    /// Stat one path.
    pub fn stat(&self, path: &str) -> Result<EntryInfo, Error> {
        let ino = self.resolve(path)?;
        let name = path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("/");
        let name = if ino == 0 { "/" } else { name };
        Ok(self.entry_info(ino, name))
    }

    /// List one directory, sorted by name.
    pub fn list(&self, path: &str) -> Result<Vec<EntryInfo>, Error> {
        let ino = self.resolve(path)?;
        let slot = self.dir_slot_of(ino)?;
        let mut result = Vec::new();
        for entry in &self.dirs[slot] {
            if entry.kind == 0 {
                continue;
            }
            if let Some(name) = entry.name() {
                result.push(self.entry_info(entry.ino, name));
            }
        }
        result.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(result)
    }

    /// Read a file. A missing block pointer is reported as damage, never as
    /// zero-filled data.
    pub fn read_file(&mut self, path: &str) -> Result<Vec<u8>, Error> {
        let ino = self.resolve(path)?;
        let node = self.inodes[ino as usize];
        if !node.is_file() {
            return Err(Error::NotAFile);
        }
        let mut out = Vec::with_capacity(node.size as usize);
        let mut remaining = node.size as usize;
        let mut index = 0usize;
        while remaining > 0 && index < MAX_FILE_BLOCKS {
            let pointer = node.pointers[index];
            if pointer == NONE {
                return Err(Error::Damaged("file is missing a block pointer"));
            }
            let block = read_block(&mut self.dev, pointer)?;
            let amount = remaining.min(BLOCK_SIZE);
            out.extend_from_slice(&block[..amount]);
            remaining -= amount;
            index += 1;
        }
        Ok(out)
    }

    /// Create an empty file.
    pub fn create_file(&mut self, path: &str, uid: u32, gid: u32, mode: u16) -> Result<u32, Error> {
        let (parent_path, name) = Self::split_parent(path)?;
        let parent = self.resolve(parent_path)?;
        let slot = self.dir_slot_of(parent)?;
        if self.lookup(slot, name).is_some() {
            return Err(Error::Exists);
        }
        let ino = self.allocate_inode(KIND_FILE, parent)?;
        if let Err(error) = self.insert_entry(slot, name, ino, 1) {
            self.inodes[ino as usize] = Inode::EMPTY;
            return Err(error);
        }
        {
            let node = &mut self.inodes[ino as usize];
            node.uid = uid;
            node.gid = gid;
            node.mode = mode;
        }
        self.commit()?;
        Ok(ino)
    }

    /// Write a file: new data goes to free blocks, is flushed, and only then
    /// becomes reachable through the committed inode.
    pub fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), Error> {
        let ino = self.resolve(path)?;
        if !self.inodes[ino as usize].is_file() {
            return Err(Error::IsADirectory);
        }
        self.store_data(ino, data)
    }

    /// Append to a file. AngelFS keeps files below 64 KiB, so the append is a
    /// rewrite into fresh blocks; the old generation stays valid until commit.
    pub fn append_file(&mut self, path: &str, data: &[u8]) -> Result<(), Error> {
        let existing = self.read_file(path)?;
        if existing.len() + data.len() > MAX_FILE_BYTES {
            return Err(Error::TooLarge);
        }
        let mut combined = Vec::with_capacity(existing.len() + data.len());
        combined.extend_from_slice(&existing);
        combined.extend_from_slice(data);
        self.write_file(path, &combined)
    }

    fn store_data(&mut self, ino: u32, data: &[u8]) -> Result<(), Error> {
        if data.len() > MAX_FILE_BYTES {
            return Err(Error::TooLarge);
        }
        let needed = blocks_for(data.len());
        let mut allocated: Vec<u32> = Vec::with_capacity(needed);
        let mut index = 0usize;
        while index < needed {
            match self.allocate_block() {
                Ok(block) => allocated.push(block),
                Err(error) => {
                    for block in &allocated {
                        self.release_block(*block);
                    }
                    return Err(error);
                }
            }
            index += 1;
        }
        // Data reaches the free blocks before any metadata names them.
        let mut buffer = [0u8; BLOCK_SIZE];
        let mut written = 0usize;
        for block in &allocated {
            buffer.fill(0);
            let amount = (data.len() - written).min(BLOCK_SIZE);
            buffer[..amount].copy_from_slice(&data[written..written + amount]);
            if let Err(error) = write_block(&mut self.dev, *block, &buffer) {
                for block in &allocated {
                    self.release_block(*block);
                }
                self.poisoned = true;
                return Err(error);
            }
            written += amount;
        }
        self.dev.flush()?;

        let old = self.inodes[ino as usize].pointers;
        let mut pointers = [NONE; MAX_FILE_BLOCKS];
        for (index, block) in allocated.iter().enumerate() {
            pointers[index] = *block;
        }
        let node = &mut self.inodes[ino as usize];
        node.pointers = pointers;
        node.size = data.len() as u32;
        node.blocks = allocated.len() as u32;
        for block in old {
            if block != NONE {
                self.release_block(block);
            }
        }
        self.commit()
    }

    /// Create a directory.
    pub fn mkdir(&mut self, path: &str, uid: u32, gid: u32, mode: u16) -> Result<u32, Error> {
        let (parent_path, name) = Self::split_parent(path)?;
        let parent = self.resolve(parent_path)?;
        let slot = self.dir_slot_of(parent)?;
        if self.lookup(slot, name).is_some() {
            return Err(Error::Exists);
        }
        let ino = self.allocate_inode(KIND_DIR, parent)?;
        let dir_slot = match self.allocate_dir_slot() {
            Ok(slot) => slot,
            Err(error) => {
                self.inodes[ino as usize] = Inode::EMPTY;
                return Err(error);
            }
        };
        if let Err(error) = self.insert_entry(slot, name, ino, 2) {
            self.inodes[ino as usize] = Inode::EMPTY;
            self.dir_used &= !(1 << dir_slot);
            return Err(error);
        }
        {
            let node = &mut self.inodes[ino as usize];
            node.uid = uid;
            node.gid = gid;
            node.mode = mode;
            node.dir_slot = dir_slot;
            node.blocks = 1;
        }
        self.commit()?;
        Ok(ino)
    }

    /// Remove a file.
    pub fn unlink(&mut self, path: &str) -> Result<(), Error> {
        let (parent_path, name) = Self::split_parent(path)?;
        let parent = self.resolve(parent_path)?;
        let slot = self.dir_slot_of(parent)?;
        let ino = self.lookup(slot, name).ok_or(Error::NotFound)?;
        if !self.inodes[ino as usize].is_file() {
            return Err(Error::IsADirectory);
        }
        self.remove_entry(slot, name)?;
        let node = self.inodes[ino as usize];
        for block in node.pointers {
            if block != NONE {
                self.release_block(block);
            }
        }
        self.inodes[ino as usize] = Inode::EMPTY;
        self.commit()
    }

    /// Remove an empty directory. The root directory cannot be removed.
    pub fn rmdir(&mut self, path: &str) -> Result<(), Error> {
        let (parent_path, name) = Self::split_parent(path)?;
        let parent = self.resolve(parent_path)?;
        let slot = self.dir_slot_of(parent)?;
        let ino = self.lookup(slot, name).ok_or(Error::NotFound)?;
        if ino == 0 {
            return Err(Error::IsADirectory);
        }
        if !self.inodes[ino as usize].is_dir() {
            return Err(Error::NotADirectory);
        }
        let dir_slot = self.inodes[ino as usize].dir_slot;
        if !self.dir_is_empty(dir_slot as usize) {
            return Err(Error::NotEmpty);
        }
        self.remove_entry(slot, name)?;
        self.dir_used &= !(1 << dir_slot);
        self.dirs[dir_slot as usize] = [DirEntry::EMPTY; DIR_ENTRIES];
        self.inodes[ino as usize] = Inode::EMPTY;
        self.commit()
    }

    /// Every reachable path with its metadata, sorted by path. Used by the VFS
    /// to import a mounted volume into its directory tree.
    pub fn tree(&self) -> Vec<(String, EntryInfo)> {
        let mut result: Vec<(String, EntryInfo)> = Vec::new();
        let mut stack: Vec<(u32, String, u32)> = vec![(0, String::new(), 0)];
        while let Some((ino, prefix, depth)) = stack.pop() {
            if depth > MAX_DEPTH {
                continue;
            }
            let slot = match self.dir_slot_of(ino) {
                Ok(slot) => slot,
                Err(_) => continue,
            };
            for entry in &self.dirs[slot] {
                if entry.kind == 0 {
                    continue;
                }
                let Some(name) = entry.name() else { continue };
                let mut path = prefix.clone();
                path.push('/');
                path.push_str(name);
                if path.len() >= PATH_MAX {
                    continue;
                }
                let info = self.entry_info(entry.ino, name);
                if info.is_dir {
                    stack.push((entry.ino, path.clone(), depth + 1));
                }
                result.push((path, info));
            }
        }
        result.sort_by(|left, right| left.0.cmp(&right.0));
        result
    }

    /// Walk the volume and report what is wrong, if anything. The checker
    /// reads from the device; it never trusts the in-memory model and never
    /// writes.
    pub fn check(&mut self) -> CheckReport {
        check(&mut self.dev)
    }

    /// Borrow the device, for diagnostics.
    pub fn device(&self) -> &D {
        &self.dev
    }

    /// Give the device back. The caller must call [`Volume::sync`] first if it
    /// needs the media to be durable.
    pub fn into_device(self) -> D {
        self.dev
    }
}
