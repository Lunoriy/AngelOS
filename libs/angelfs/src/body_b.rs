/// An opened AngelFS volume. Every mutating call writes its data blocks to
/// blocks that the live generation calls free, flushes, writes a complete new
/// metadata snapshot, flushes, and then writes the other superblock slot.
pub struct Volume<D: BlockDevice> {
    dev: D,
    version: u32,
    total_blocks: u32,
    generation: u32,
    live_slot: u8,
    inodes: Vec<Inode>,
    dirs: Vec<DirBlock>,
    bitmap: Vec<u8>,
    dir_used: u64,
    recovered: bool,
    poisoned: bool,
    /// Returns seconds since the UNIX epoch for inode timestamps.
    clock: alloc::boxed::Box<dyn Fn() -> u64 + Send>,
}

impl<D: BlockDevice> Volume<D> {
    fn geo(&self) -> Geometry {
        // Every Volume is built only after its version was validated.
        geometry(self.version).unwrap_or(GEO_V2)
    }

    /// On-disk format version of this volume.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// Largest file size this volume accepts in bytes.
    pub fn max_file_bytes(&self) -> usize {
        self.geo().max_file_bytes
    }

    /// Format a volume with the current on-disk version (version 3). Both
    /// superblock slots are erased and slot 0 is written with generation 1.
    /// Formatting is deliberately destructive and is not a crash-safe
    /// operation; it is the only operation that touches both slots.
    pub fn format(dev: &mut D, total_blocks: u32) -> Result<(), Error> {
        Self::format_at_version(dev, total_blocks, VERSION)
    }

    /// Format a legacy version 1 volume (124 inodes, 16 direct pointers,
    /// 64 KiB files). Used by the compatibility tests and to prepare an old
    /// image for a mount test.
    pub fn format_legacy(dev: &mut D, total_blocks: u32) -> Result<(), Error> {
        Self::format_at_version(dev, total_blocks, VERSION_1)
    }

    /// Format a volume with an explicit version. Only versions 1 and 2 exist.
    pub fn format_at_version(dev: &mut D, total_blocks: u32, version: u32) -> Result<(), Error> {
        let geo = geometry(version).ok_or(Error::UnsupportedVersion(version))?;
        if total_blocks < geo.min_blocks || total_blocks > MAX_BLOCKS {
            return Err(Error::InvalidGeometry);
        }
        if dev.sector_count() < total_blocks as u64 * SECTORS_PER_BLOCK {
            return Err(Error::DeviceTooSmall);
        }
        let mut inodes: Vec<Inode> = Vec::with_capacity(geo.inode_count);
        let mut index = 0usize;
        while index < geo.inode_count {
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

        let dirs: Vec<DirBlock> = vec![DirBlock::EMPTY; geo.dir_blocks];
        let mut bitmap = vec![0u8; BLOCK_SIZE - 4];
        let mut block = 0u32;
        while block < geo.data_first_block && block < total_blocks {
            bitmap_set(&mut bitmap, block, true);
            block += 1;
        }

        let mut volume = Volume {
            dev,
            version,
            total_blocks,
            generation: 1,
            live_slot: 0,
            inodes,
            dirs,
            bitmap,
            dir_used: 1,
            recovered: false,
            poisoned: false,
            clock: alloc::boxed::Box::new(|| 0u64),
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

    /// Open a volume with a zero clock. Used by tests that do not inspect
    /// timestamps; the kernel mounts through [`Volume::mount_with_clock`].
    pub fn mount(dev: D) -> Result<Self, Error> {
        Self::mount_with_clock(dev, || 0u64)
    }

    /// Open a volume. The superblock slot with the highest valid generation is
    /// tried first; if its metadata is damaged the other slot is tried, which
    /// is the state before the interrupted commit. Version 1 images mount with
    /// their old geometry and stay version 1. Version 2 images mount with the
    /// old inode layout and upgrade to version 3 on the next write.
    pub fn mount_with_clock<F>(mut dev: D, clock: F) -> Result<Self, Error>
    where
        F: Fn() -> u64 + Send + 'static,
    {
        if dev.sector_count() < V1_MIN_BLOCKS as u64 * SECTORS_PER_BLOCK {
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
                // Report an unknown version when a slot carries magic, a
                // valid checksum and a version neither reader supports.
                let version_a = le32(&block_a, 8);
                if block_a[0..8] == MAGIC
                    && block_crc_ok(&block_a)
                    && geometry(version_a).is_none()
                {
                    return Err(Error::UnsupportedVersion(version_a));
                }
                let version_b = le32(&block_b, 8);
                if block_b[0..8] == MAGIC
                    && block_crc_ok(&block_b)
                    && geometry(version_b).is_none()
                {
                    return Err(Error::UnsupportedVersion(version_b));
                }
                return Err(Error::Damaged("both superblock slots failed their checksum"));
            }
            return Err(Error::NotAngelFs);
        }

        let mut candidates: [(u8, Superblock); 2] = [
            (
                0,
                Superblock {
                    version: 0,
                    slot: 0,
                    generation: 0,
                    total_blocks: 0,
                    free_blocks: 0,
                    used_inodes: 0,
                    meta_blocks: 0,
                    inode_count: 0,
                    dir_blocks: 0,
                    data_first_block: 0,
                },
            );
            2
        ];
        let mut count = 0usize;
        if let Some(superblock) = parsed_a {
            candidates[count] = (0, superblock);
            count += 1;
        }
        if let Some(superblock) = parsed_b {
            candidates[count] = (1, superblock);
            count += 1;
        }
        if count == 2 && candidates[1].1.generation > candidates[0].1.generation {
            candidates.swap(0, 1);
        }
        let newest_generation = candidates[0].1.generation;

        let mut failure = Error::Damaged("no snapshot could be read");
        let mut chosen: Option<(u8, Superblock, Snapshot)> = None;
        let mut index = 0usize;
        while index < count {
            let (slot, superblock) = candidates[index];
            let geo = match geometry(superblock.version) {
                Some(geo) => geo,
                None => {
                    failure = Error::UnsupportedVersion(superblock.version);
                    index += 1;
                    continue;
                }
            };
            match read_snapshot(&mut dev, slot, superblock.generation, geo) {
                Ok(snapshot) => {
                    let total_blocks = superblock.total_blocks;
                    if superblock.free_blocks > dev.sector_count() as u32 {
                        failure = Error::Damaged("free block count is impossible");
                        index += 1;
                        continue;
                    }
                    if total_blocks as u64 * SECTORS_PER_BLOCK > dev.sector_count() {
                        failure = Error::DeviceTooSmall;
                        index += 1;
                        continue;
                    }
                    let analysis = analyze(&mut dev, &snapshot, total_blocks, geo);
                    if let Some(first) = analysis.issues.first() {
                        failure = Error::Damaged(first.kind);
                        index += 1;
                        continue;
                    }
                    chosen = Some((slot, superblock, snapshot));
                    break;
                }
                Err(error) => {
                    failure = error;
                }
            }
            index += 1;
        }
        let Some((slot, superblock, snapshot)) = chosen else {
            return Err(failure);
        };
        // "Recovered" means the newest pair was not usable: a written slot
        // failed its checksum or the newest snapshot was rejected and the
        // previous generation was used. An unused, never-written slot is not
        // damage and does not set the flag.
        let recovered = damaged_slots > 0 || superblock.generation != newest_generation;
        Ok(Volume {
            dev,
            version: superblock.version,
            total_blocks: superblock.total_blocks,
            generation: superblock.generation,
            live_slot: slot,
            inodes: snapshot.inodes,
            dirs: snapshot.dirs,
            bitmap: snapshot.bitmap,
            dir_used: snapshot.dir_used,
            recovered,
            poisoned: false,
            clock: alloc::boxed::Box::new(clock),
        })
    }

    /// Flush buffered writes. All mutations flush as part of their commit;
    /// `sync` exists for unmount and for callers that want an extra barrier.
    pub fn sync(&mut self) -> Result<(), Error> {
        self.dev.flush()
    }

    pub fn info(&self) -> VolumeInfo {
        VolumeInfo {
            version: self.version,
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
        let geo = self.geo();
        let superblock = Superblock {
            version: self.version,
            slot,
            generation,
            total_blocks: self.total_blocks,
            free_blocks: count_free(&self.bitmap, self.total_blocks),
            used_inodes: count_used_inodes(&self.inodes),
            meta_blocks: geo.meta_blocks,
            inode_count: geo.inode_count as u32,
            dir_blocks: geo.dir_blocks as u32,
            data_first_block: geo.data_first_block,
        };
        encode_superblock(&superblock)
    }

    fn write_snapshot(&mut self, slot: u8, generation: u32) -> Result<(), Error> {
        let geo = self.geo();
        let base = snapshot_base_for(self.version, slot);
        let header = encode_meta_header(
            generation,
            self.dir_used,
            count_free(&self.bitmap, self.total_blocks),
            count_used_inodes(&self.inodes),
            self.version,
        );
        write_block(&mut self.dev, base, &header)?;
        let mut index = 0u32;
        while index < geo.inode_blocks {
            let block = encode_inode_block(
                &self.inodes,
                index as usize,
                self.version,
                geo.inode_count,
            );
            write_block(&mut self.dev, base + 1 + index, &block)?;
            index += 1;
        }
        let mut slot_index = 0usize;
        while slot_index < geo.dir_blocks {
            let block = encode_dir_block(&self.dirs[slot_index], self.version);
            write_block(
                &mut self.dev,
                base + 1 + geo.inode_blocks + slot_index as u32,
                &block,
            )?;
            slot_index += 1;
        }
        let mut bitmap_block = [0u8; BLOCK_SIZE];
        bitmap_block[..BLOCK_SIZE - 4].copy_from_slice(&self.bitmap);
        set_block_crc(&mut bitmap_block);
        write_block(&mut self.dev, base + geo.meta_blocks - 1, &bitmap_block)?;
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
        // A version 2 volume keeps its geometry but upgrades to the current
        // inode layout on its first write. Version 1 stays version 1.
        if self.version == VERSION_2 {
            self.version = VERSION;
        }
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
        let first = self.geo().data_first_block;
        let mut block = first;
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
        let first = self.geo().data_first_block;
        if block >= first && block < self.total_blocks {
            bitmap_set(&mut self.bitmap, block, false);
        }
    }

    fn release_allocated(&mut self, blocks: &[u32]) {
        for block in blocks {
            self.release_block(*block);
        }
    }

    fn file_metadata_blocks(&mut self, node: Inode) -> Result<Vec<u32>, Error> {
        let mut blocks = Vec::new();
        if node.indirect != NONE {
            blocks.push(node.indirect);
        }
        if self.geo().version >= VERSION_2 && node.pointers[8] != NONE {
            let root = self.read_indirect_block(node.pointers[8])?;
            blocks.push(node.pointers[8]);
            let extra = blocks_for(node.size as usize)
                .saturating_sub(DIRECT_BLOCKS + INDIRECT_POINTERS);
            let children = extra.div_ceil(INDIRECT_POINTERS);
            for index in 0..children {
                let child = le32(&root, index * 4);
                if child == NONE {
                    return Err(Error::Damaged("file is missing an indirect block"));
                }
                blocks.push(child);
            }
        }
        Ok(blocks)
    }

    fn write_pointer_table(&mut self, pointers: &[u32], fresh: &mut Vec<u32>) -> Result<u32, Error> {
        let mut table = [0u8; BLOCK_SIZE];
        for entry in 0..INDIRECT_POINTERS {
            put32(&mut table, entry * 4, NONE);
        }
        for (entry, pointer) in pointers.iter().enumerate() {
            put32(&mut table, entry * 4, *pointer);
        }
        set_block_crc(&mut table);
        let block = self.allocate_block()?;
        fresh.push(block);
        if let Err(error) = write_block(&mut self.dev, block, &table) {
            self.poisoned = true;
            return Err(error);
        }
        Ok(block)
    }

    fn write_file_map(&mut self, map: &[u32], fresh: &mut Vec<u32>) -> Result<(u32, u32), Error> {
        let direct = self.geo().direct_blocks;
        if map.len() <= direct {
            return Ok((NONE, NONE));
        }
        let single_end = map.len().min(direct + INDIRECT_POINTERS);
        let single = self.write_pointer_table(&map[direct..single_end], fresh)?;
        if map.len() == single_end {
            return Ok((single, NONE));
        }
        let mut children = Vec::new();
        for chunk in map[single_end..].chunks(INDIRECT_POINTERS) {
            children.push(self.write_pointer_table(chunk, fresh)?);
        }
        let double = self.write_pointer_table(&children, fresh)?;
        Ok((single, double))
    }

    fn allocate_inode(&mut self, kind: u16, parent: u32) -> Result<u32, Error> {
        let count = self.inodes.len();
        let mut ino = 0usize;
        while ino < count {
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
                    created: 0,
                    modified: 0,
                    accessed: 0,
                    pointers: [NONE; 16],
                    indirect: NONE,
                };
                return Ok(ino as u32);
            }
            ino += 1;
        }
        Err(Error::TableFull)
    }

    fn allocate_dir_slot(&mut self) -> Result<u32, Error> {
        let count = self.dirs.len();
        let mut slot = 0usize;
        while slot < count {
            if self.dir_used & (1u64 << slot) == 0 {
                self.dir_used |= 1u64 << slot;
                self.dirs[slot] = DirBlock::EMPTY;
                return Ok(slot as u32);
            }
            slot += 1;
        }
        Err(Error::TableFull)
    }

    fn chain_slots(&self, head: usize) -> Vec<usize> {
        let mut chain = Vec::new();
        let mut current = head as u32;
        let max = self.dirs.len();
        while current != NONE && (current as usize) < max && chain.len() <= max {
            let slot = current as usize;
            if chain.contains(&slot) {
                break;
            }
            chain.push(slot);
            current = self.dirs[slot].next;
        }
        chain
    }

    fn dir_slot_of(&self, ino: u32) -> Result<usize, Error> {
        let node = self.inodes.get(ino as usize).ok_or(Error::NotFound)?;
        if !node.is_dir() {
            return Err(Error::NotADirectory);
        }
        if node.dir_slot >= self.dirs.len() as u32 {
            return Err(Error::Damaged("directory inode has no block"));
        }
        Ok(node.dir_slot as usize)
    }

    fn lookup(&self, dir_slot: usize, name: &str) -> Option<u32> {
        for slot in self.chain_slots(dir_slot) {
            let entries = &self.dirs.get(slot)?.entries;
            for entry in entries {
                if entry.kind != 0 && entry.name() == Some(name) {
                    return Some(entry.ino);
                }
            }
        }
        None
    }

    fn insert_entry(
        &mut self,
        parent_ino: u32,
        name: &str,
        ino: u32,
        kind: u8,
    ) -> Result<(), Error> {
        let head = self.dir_slot_of(parent_ino)?;
        let bytes = name.as_bytes();
        let chain = self.chain_slots(head);
        for slot in &chain {
            if self.dirs[*slot]
                .entries
                .iter()
                .any(|entry| entry.kind != 0 && entry.name() == Some(name))
            {
                return Err(Error::Exists);
            }
        }
        for slot in &chain {
            for entry in self.dirs[*slot].entries.iter_mut() {
                if entry.kind == 0 {
                    entry.ino = ino;
                    entry.kind = kind;
                    entry.name_len = bytes.len() as u8;
                    entry.name = [0; DIR_NAME_MAX];
                    entry.name[..bytes.len()].copy_from_slice(bytes);
                    return Ok(());
                }
            }
        }
        if !self.geo().directory_chains {
            return Err(Error::DirectoryFull);
        }
        let new_slot = match self.allocate_dir_slot() {
            Ok(slot) => slot,
            Err(error) => return Err(error),
        };
        if let Some(last) = chain.last() {
            self.dirs[*last].next = new_slot;
        }
        {
            let entry = &mut self.dirs[new_slot as usize].entries[0];
            entry.ino = ino;
            entry.kind = kind;
            entry.name_len = bytes.len() as u8;
            entry.name = [0; DIR_NAME_MAX];
            entry.name[..bytes.len()].copy_from_slice(bytes);
        }
        let length = self.chain_slots(head).len() as u32;
        self.inodes[parent_ino as usize].blocks = length;
        Ok(())
    }

    fn remove_entry(&mut self, dir_slot: usize, name: &str) -> Result<u32, Error> {
        for slot in self.chain_slots(dir_slot) {
            let entries = self
                .dirs
                .get_mut(slot)
                .ok_or(Error::Damaged("directory slot"))?;
            for entry in entries.entries.iter_mut() {
                if entry.kind != 0 && entry.name() == Some(name) {
                    let ino = entry.ino;
                    *entry = DirEntry::EMPTY;
                    return Ok(ino);
                }
            }
        }
        Err(Error::NotFound)
    }

    fn dir_is_empty(&self, dir_slot: usize) -> bool {
        for slot in self.chain_slots(dir_slot) {
            match self.dirs.get(slot) {
                Some(block) => {
                    if block.entries.iter().any(|entry| entry.kind != 0) {
                        return false;
                    }
                }
                None => return false,
            }
        }
        true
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
            created: node.created,
            modified: node.modified,
            accessed: node.accessed,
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
        for block_slot in self.chain_slots(slot) {
            if let Some(block) = self.dirs.get(block_slot) {
                for entry in &block.entries {
                    if entry.kind == 0 {
                        continue;
                    }
                    if let Some(name) = entry.name() {
                        result.push(self.entry_info(entry.ino, name));
                    }
                }
            }
        }
        result.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(result)
    }

    fn read_indirect_block(&mut self, pointer: u32) -> Result<[u8; BLOCK_SIZE], Error> {
        let block = read_block(&mut self.dev, pointer)?;
        if !block_crc_ok(&block) {
            return Err(Error::Damaged("indirect block checksum mismatch"));
        }
        Ok(block)
    }

    /// Data block pointers of a file, in logical order, for its current size.
    fn file_block_pointers(&mut self, ino: u32) -> Result<Vec<u32>, Error> {
        let geo = self.geo();
        let node = self.inodes[ino as usize];
        if !node.is_file() {
            return Err(Error::NotAFile);
        }
        let expected = blocks_for(node.size as usize);
        let mut pointers = Vec::with_capacity(expected);
        let mut index = 0usize;
        while index < expected && index < geo.direct_blocks {
            let pointer = node.pointers[index];
            if pointer == NONE {
                return Err(Error::Damaged("file is missing a block pointer"));
            }
            pointers.push(pointer);
            index += 1;
        }
        if expected > geo.direct_blocks {
            if node.indirect == NONE {
                return Err(Error::Damaged("file is missing an indirect block"));
            }
            let block = self.read_indirect_block(node.indirect)?;
            let extra = (expected - geo.direct_blocks).min(INDIRECT_POINTERS);
            let mut entry = 0usize;
            while entry < extra {
                let pointer = le32(&block, entry * 4);
                if pointer == NONE {
                    return Err(Error::Damaged("file is missing a block pointer"));
                }
                pointers.push(pointer);
                entry += 1;
            }
        }
        if expected > geo.direct_blocks + INDIRECT_POINTERS {
            let root = node.pointers[8];
            if root == NONE {
                return Err(Error::Damaged("file is missing a double-indirect block"));
            }
            let root_block = self.read_indirect_block(root)?;
            let mut remaining = expected - geo.direct_blocks - INDIRECT_POINTERS;
            let mut group = 0usize;
            while remaining > 0 {
                let child = le32(&root_block, group * 4);
                if child == NONE {
                    return Err(Error::Damaged("file is missing an indirect block"));
                }
                let table = self.read_indirect_block(child)?;
                let count = remaining.min(INDIRECT_POINTERS);
                for entry in 0..count {
                    let pointer = le32(&table, entry * 4);
                    if pointer == NONE {
                        return Err(Error::Damaged("file is missing a block pointer"));
                    }
                    pointers.push(pointer);
                }
                remaining -= count;
                group += 1;
            }
        }
        Ok(pointers)
    }

    /// Read at most `out.len()` bytes starting at `offset` into `out`. Reads
    /// go through the block map one 4096-byte block at a time and never load
    /// the rest of the file. Returns the number of bytes copied; 0 at EOF.
    pub fn read_at(
        &mut self,
        path: &str,
        offset: usize,
        out: &mut [u8],
    ) -> Result<usize, Error> {
        let ino = self.resolve(path)?;
        let node = self.inodes[ino as usize];
        if !node.is_file() {
            return Err(Error::NotAFile);
        }
        let size = node.size as usize;
        if offset >= size || out.is_empty() {
            self.touch_accessed(ino)?;
            return Ok(0);
        }
        let amount = out.len().min(size - offset);
        let pointers = self.file_block_pointers(ino)?;
        let mut copied = 0usize;
        while copied < amount {
            let position = offset + copied;
            let logical = position / BLOCK_SIZE;
            let in_block = position % BLOCK_SIZE;
            let chunk = (amount - copied).min(BLOCK_SIZE - in_block);
            let pointer = *pointers
                .get(logical)
                .ok_or(Error::Damaged("file is missing a block pointer"))?;
            let block = read_block(&mut self.dev, pointer)?;
            out[copied..copied + chunk].copy_from_slice(&block[in_block..in_block + chunk]);
            copied += chunk;
        }
        self.touch_accessed(ino)?;
        Ok(copied)
    }

    /// Advance the access time of one inode. The commit only runs when the
    /// second count changes, so repeated reads within one second are free.
    fn touch_accessed(&mut self, ino: u32) -> Result<(), Error> {
        let now = (self.clock)();
        if self.inodes[ino as usize].accessed != now {
            self.inodes[ino as usize].accessed = now;
            self.commit()?;
        }
        Ok(())
    }

    /// Alias for [`Volume::read_at`]: block-wise read without a whole-file
    /// buffer.
    pub fn read_range(
        &mut self,
        path: &str,
        offset: usize,
        out: &mut [u8],
    ) -> Result<usize, Error> {
        self.read_at(path, offset, out)
    }

    /// Read a file. A missing block pointer is reported as damage, never as
    /// zero-filled data. This convenience call returns the whole file; use
    /// [`Volume::read_at`] to read pieces without a whole-file buffer.
    pub fn read_file(&mut self, path: &str) -> Result<Vec<u8>, Error> {
        let ino = self.resolve(path)?;
        let node = self.inodes[ino as usize];
        if !node.is_file() {
            return Err(Error::NotAFile);
        }
        let mut out = vec![0u8; node.size as usize];
        let amount = self.read_at(path, 0, &mut out)?;
        if amount != out.len() {
            return Err(Error::Damaged("file size changed during read"));
        }
        Ok(out)
    }

    /// Create an empty file.
    pub fn create_file(
        &mut self,
        path: &str,
        uid: u32,
        gid: u32,
        mode: u16,
    ) -> Result<u32, Error> {
        let (parent_path, name) = Self::split_parent(path)?;
        let parent = self.resolve(parent_path)?;
        let slot = self.dir_slot_of(parent)?;
        if self.lookup(slot, name).is_some() {
            return Err(Error::Exists);
        }
        let ino = self.allocate_inode(KIND_FILE, parent)?;
        if let Err(error) = self.insert_entry(parent, name, ino, 1) {
            self.inodes[ino as usize] = Inode::EMPTY;
            return Err(error);
        }
        {
            let now = (self.clock)();
            let node = &mut self.inodes[ino as usize];
            node.uid = uid;
            node.gid = gid;
            node.mode = mode;
            node.created = now;
            node.modified = now;
            node.accessed = now;
        }
        self.commit()?;
        Ok(ino)
    }

    /// Replace a whole file in one atomic commit. New data goes to free blocks
    /// block by block; unchanged blocks keep their old pointer. On a power cut
    /// the old file or the new file is visible, never a mix.
    pub fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), Error> {
        let ino = self.resolve(path)?;
        if !self.inodes[ino as usize].is_file() {
            return Err(Error::IsADirectory);
        }
        self.rewrite_file(ino, data)
    }

    fn rewrite_file(&mut self, ino: u32, data: &[u8]) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        let geo = self.geo();
        if data.len() > geo.max_file_bytes {
            return Err(Error::TooLarge);
        }
        let node = self.inodes[ino as usize];
        let old_map = self.file_block_pointers(ino)?;
        let old_metadata = self.file_metadata_blocks(node)?;
        let new_blocks = blocks_for(data.len());
        if new_blocks > geo.max_file_blocks {
            return Err(Error::TooLarge);
        }
        let mut new_map = vec![NONE; new_blocks];
        let mut fresh: Vec<u32> = Vec::new();
        let mut buffer = [0u8; BLOCK_SIZE];
        let mut index = 0usize;
        while index < new_blocks {
            buffer.fill(0);
            let start = index * BLOCK_SIZE;
            let amount = (data.len() - start).min(BLOCK_SIZE);
            buffer[..amount].copy_from_slice(&data[start..start + amount]);
            let mut reused = false;
            if index < old_map.len() && old_map[index] != NONE {
                let old_pointer = old_map[index];
                match read_block(&mut self.dev, old_pointer) {
                    Ok(old_block) => {
                        if old_block == buffer {
                            new_map[index] = old_pointer;
                            reused = true;
                        }
                    }
                    Err(error) => {
                        self.release_allocated(&fresh);
                        return Err(error);
                    }
                }
            }
            if !reused {
                let block = match self.allocate_block() {
                    Ok(block) => block,
                    Err(error) => {
                        self.release_allocated(&fresh);
                        return Err(error);
                    }
                };
                fresh.push(block);
                if let Err(error) = write_block(&mut self.dev, block, &buffer) {
                    self.release_allocated(&fresh);
                    self.poisoned = true;
                    return Err(error);
                }
                new_map[index] = block;
            }
            index += 1;
        }

        let (new_indirect, new_double) = match self.write_file_map(&new_map, &mut fresh) {
            Ok(map) => map,
            Err(error) => {
                self.release_allocated(&fresh);
                return Err(error);
            }
        };

        if let Err(error) = self.dev.flush() {
            self.release_allocated(&fresh);
            self.poisoned = true;
            return Err(error);
        }

        {
            let stored = &mut self.inodes[ino as usize];
            let mut index = 0usize;
            while index < 16 {
                stored.pointers[index] = if index < geo.direct_blocks && index < new_blocks {
                    new_map[index]
                } else {
                    NONE
                };
                index += 1;
            }
            stored.indirect = new_indirect;
            if geo.version >= VERSION_2 {
                stored.pointers[8] = new_double;
            }
            stored.size = data.len() as u32;
            stored.blocks = new_blocks as u32;
            stored.modified = (self.clock)();
        }

        let mut old_index = 0usize;
        while old_index < old_map.len() {
            let pointer = old_map[old_index];
            if pointer != NONE && !new_map.iter().any(|item| *item == pointer) {
                self.release_block(pointer);
            }
            old_index += 1;
        }
        self.release_allocated(&old_metadata);
        self.commit()
    }

    /// Write `data` at `offset` without replacing untouched blocks. Only the
    /// blocks touched by this range (plus one indirect block when the file
    /// grows past the direct pointers) are allocated; a block-wise write never
    /// needs a second copy of the whole file. The call is one commit, so a
    /// power cut leaves the old content or the new content of this call.
    pub fn write_at(&mut self, path: &str, offset: usize, data: &[u8]) -> Result<(), Error> {
        let ino = self.resolve(path)?;
        if !self.inodes[ino as usize].is_file() {
            return Err(Error::IsADirectory);
        }
        self.write_at_ino(ino, offset, data)
    }

    /// Alias for [`Volume::write_at`].
    pub fn write_range(&mut self, path: &str, offset: usize, data: &[u8]) -> Result<(), Error> {
        self.write_at(path, offset, data)
    }

    fn write_at_ino(&mut self, ino: u32, offset: usize, data: &[u8]) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        let geo = self.geo();
        let node = self.inodes[ino as usize];
        if data.is_empty() {
            return Ok(());
        }
        let end = match offset.checked_add(data.len()) {
            Some(end) => end,
            None => return Err(Error::TooLarge),
        };
        if end > geo.max_file_bytes {
            return Err(Error::TooLarge);
        }
        let old_size = node.size as usize;
        let old_map = self.file_block_pointers(ino)?;
        let old_blocks = old_map.len();
        let old_metadata = self.file_metadata_blocks(node)?;
        let new_size = old_size.max(end);
        let new_blocks = blocks_for(new_size);
        if new_blocks > geo.max_file_blocks {
            return Err(Error::TooLarge);
        }
        let mut new_map = vec![NONE; new_blocks];
        let mut index = 0usize;
        while index < old_blocks && index < new_blocks {
            new_map[index] = old_map[index];
            index += 1;
        }

        let first_block = offset / BLOCK_SIZE;
        let last_block = (end - 1) / BLOCK_SIZE;
        let mut fresh: Vec<u32> = Vec::new();
        let mut buffer = [0u8; BLOCK_SIZE];

        // A gap between the old end and the write offset is zero filled.
        let mut gap = old_blocks;
        while gap < first_block && gap < new_blocks {
            buffer.fill(0);
            let block = match self.allocate_block() {
                Ok(block) => block,
                Err(error) => {
                    self.release_allocated(&fresh);
                    return Err(error);
                }
            };
            fresh.push(block);
            if let Err(error) = write_block(&mut self.dev, block, &buffer) {
                self.release_allocated(&fresh);
                self.poisoned = true;
                return Err(error);
            }
            new_map[gap] = block;
            gap += 1;
        }

        let mut logical = first_block;
        while logical <= last_block && logical < new_blocks {
            let block_start = logical * BLOCK_SIZE;
            let slice_start = offset.max(block_start);
            let slice_end = end.min(block_start + BLOCK_SIZE);
            let covers_block = slice_start == block_start && slice_end == block_start + BLOCK_SIZE;
            buffer.fill(0);
            if logical < old_blocks && !covers_block {
                let old_pointer = old_map[logical];
                let old_block = match read_block(&mut self.dev, old_pointer) {
                    Ok(block) => block,
                    Err(error) => {
                        self.release_allocated(&fresh);
                        return Err(error);
                    }
                };
                buffer.copy_from_slice(&old_block);
            }
            let target_start = slice_start - block_start;
            let target_end = slice_end - block_start;
            buffer[target_start..target_end]
                .copy_from_slice(&data[slice_start - offset..slice_end - offset]);
            let block = match self.allocate_block() {
                Ok(block) => block,
                Err(error) => {
                    self.release_allocated(&fresh);
                    return Err(error);
                }
            };
            fresh.push(block);
            if let Err(error) = write_block(&mut self.dev, block, &buffer) {
                self.release_allocated(&fresh);
                self.poisoned = true;
                return Err(error);
            }
            new_map[logical] = block;
            logical += 1;
        }

        let (new_indirect, new_double) = match self.write_file_map(&new_map, &mut fresh) {
            Ok(map) => map,
            Err(error) => {
                self.release_allocated(&fresh);
                return Err(error);
            }
        };

        if let Err(error) = self.dev.flush() {
            self.release_allocated(&fresh);
            self.poisoned = true;
            return Err(error);
        }

        {
            let stored = &mut self.inodes[ino as usize];
            let mut index = 0usize;
            while index < 16 {
                stored.pointers[index] = if index < geo.direct_blocks && index < new_blocks {
                    new_map[index]
                } else {
                    NONE
                };
                index += 1;
            }
            stored.indirect = new_indirect;
            if geo.version >= VERSION_2 {
                stored.pointers[8] = new_double;
            }
            stored.size = new_size as u32;
            stored.blocks = new_blocks as u32;
            stored.modified = (self.clock)();
        }

        let mut old_index = 0usize;
        while old_index < old_map.len() {
            let pointer = old_map[old_index];
            if pointer != NONE && !new_map.iter().any(|item| *item == pointer) {
                self.release_block(pointer);
            }
            old_index += 1;
        }
        self.release_allocated(&old_metadata);
        self.commit()
    }

    /// Append to a file. The old blocks stay in place; only the new tail is
    /// allocated, so appending does not need a second copy of the file and a
    /// power cut leaves the old file or the extended file.
    pub fn append_file(&mut self, path: &str, data: &[u8]) -> Result<(), Error> {
        let ino = self.resolve(path)?;
        let node = self.inodes[ino as usize];
        if !node.is_file() {
            return Err(Error::NotAFile);
        }
        if data.is_empty() {
            return Ok(());
        }
        let size = node.size as usize;
        self.write_at_ino(ino, size, data)
    }

    /// Move or rename a file or directory inside the volume. The inode and
    /// its three timestamps are not modified by the move.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        let (from_parent_path, from_name) = Self::split_parent(from)?;
        let (to_parent_path, to_name) = Self::split_parent(to)?;
        let from_parent = self.resolve(from_parent_path)?;
        let to_parent = self.resolve(to_parent_path)?;
        let from_slot = self.dir_slot_of(from_parent)?;
        let to_slot = self.dir_slot_of(to_parent)?;
        let ino = self.lookup(from_slot, from_name).ok_or(Error::NotFound)?;
        if ino == 0 {
            return Err(Error::IsADirectory);
        }
        if self.lookup(to_slot, to_name).is_some() {
            return Err(Error::Exists);
        }
        let kind = if self.inodes[ino as usize].is_dir() { 2u8 } else { 1u8 };
        if kind == 2 {
            let mut cursor = to_parent;
            let mut depth = 0u32;
            loop {
                if cursor == ino {
                    return Err(Error::InvalidName);
                }
                if cursor == 0 || depth > MAX_DEPTH {
                    break;
                }
                cursor = self.inodes[cursor as usize].parent;
                depth += 1;
            }
        }
        self.remove_entry(from_slot, from_name)?;
        if let Err(error) = self.insert_entry(to_parent, to_name, ino, kind) {
            // Put the old directory entry back so a full destination leaves
            // the source where it was.
            let _ = self.insert_entry(from_parent, from_name, ino, kind);
            return Err(error);
        }
        self.inodes[ino as usize].parent = to_parent;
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
        {
            let now = (self.clock)();
            let node = &mut self.inodes[ino as usize];
            node.uid = uid;
            node.gid = gid;
            node.mode = mode;
            node.dir_slot = dir_slot;
            node.blocks = 1;
            node.created = now;
            node.modified = now;
            node.accessed = now;
        }
        if let Err(error) = self.insert_entry(parent, name, ino, 2) {
            self.inodes[ino as usize] = Inode::EMPTY;
            self.dir_used &= !(1u64 << dir_slot);
            self.dirs[dir_slot as usize] = DirBlock::EMPTY;
            return Err(error);
        }
        self.commit()?;
        Ok(ino)
    }

    /// Remove a file and free its direct blocks, indirect block and inode.
    pub fn unlink(&mut self, path: &str) -> Result<(), Error> {
        let (parent_path, name) = Self::split_parent(path)?;
        let parent = self.resolve(parent_path)?;
        let slot = self.dir_slot_of(parent)?;
        let ino = self.lookup(slot, name).ok_or(Error::NotFound)?;
        if !self.inodes[ino as usize].is_file() {
            return Err(Error::IsADirectory);
        }
        let node = self.inodes[ino as usize];
        let old_map = self.file_block_pointers(ino)?;
        let old_metadata = self.file_metadata_blocks(node)?;
        self.remove_entry(slot, name)?;
        let mut index = 0usize;
        while index < old_map.len() {
            if old_map[index] != NONE {
                self.release_block(old_map[index]);
            }
            index += 1;
        }
        self.release_allocated(&old_metadata);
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
        let chain = self.chain_slots(dir_slot as usize);
        self.remove_entry(slot, name)?;
        for block_slot in chain {
            self.dir_used &= !(1u64 << block_slot);
            self.dirs[block_slot] = DirBlock::EMPTY;
        }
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
            for block_slot in self.chain_slots(slot) {
                let Some(block) = self.dirs.get(block_slot) else {
                    continue;
                };
                for entry in &block.entries {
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

/// Offline checker. Reads both superblock slots, verifies every metadata
/// block checksum of the newest readable snapshot, walks the directory tree,
/// and compares the free-space bitmap with the blocks actually in use.
pub fn check<D: BlockDevice>(dev: &mut D) -> CheckReport {
    let mut report = CheckReport::empty();
    let block_a = match read_block(dev, 0) {
        Ok(block) => block,
        Err(_) => {
            issue(
                &mut report.issues,
                "superblock unreadable",
                0,
                0,
                String::from("block 0 could not be read"),
            );
            return report;
        }
    };
    let block_b = match read_block(dev, 1) {
        Ok(block) => block,
        Err(_) => {
            issue(
                &mut report.issues,
                "superblock unreadable",
                1,
                0,
                String::from("block 1 could not be read"),
            );
            return report;
        }
    };
    report.slot_a = parse_superblock(&block_a, 0);
    report.slot_b = parse_superblock(&block_b, 1);
    if report.slot_a.is_none() && block_a[0..8] == MAGIC {
        issue(
            &mut report.issues,
            "superblock slot A damaged",
            0,
            0,
            String::from("slot A has the magic but no valid version or checksum"),
        );
    }
    if report.slot_b.is_none() && block_b[0..8] == MAGIC {
        issue(
            &mut report.issues,
            "superblock slot B damaged",
            1,
            0,
            String::from("slot B has the magic but no valid version or checksum"),
        );
    }

    let mut candidates: [(u8, Superblock); 2] = [
        (
            0,
            Superblock {
                version: 0,
                slot: 0,
                generation: 0,
                total_blocks: 0,
                free_blocks: 0,
                used_inodes: 0,
                meta_blocks: 0,
                inode_count: 0,
                dir_blocks: 0,
                data_first_block: 0,
            },
        );
        2
    ];
    let mut count = 0usize;
    if let Some(superblock) = report.slot_a {
        candidates[count] = (0, superblock);
        count += 1;
    }
    if let Some(superblock) = report.slot_b {
        candidates[count] = (1, superblock);
        count += 1;
    }
    if count == 2 && candidates[1].1.generation > candidates[0].1.generation {
        candidates.swap(0, 1);
    }
    if count == 0 {
        issue(
            &mut report.issues,
            "volume has no valid superblock",
            0,
            0,
            String::from("both superblock slots are damaged"),
        );
        return report;
    }
    let newest = candidates[0].1.generation;
    report.total_blocks = candidates[0].1.total_blocks;

    let mut index = 0usize;
    let mut analysis: Option<Analysis> = None;
    while index < count {
        let (slot, superblock) = candidates[index];
        let geo = match geometry(superblock.version) {
            Some(geo) => geo,
            None => {
                issue(
                    &mut report.issues,
                    "metadata snapshot unreadable",
                    snapshot_base_for(superblock.version, slot),
                    0,
                    format!("slot {} has an unsupported format version", slot),
                );
                index += 1;
                continue;
            }
        };
        match read_snapshot(dev, slot, superblock.generation, geo) {
            Ok(snapshot) => {
                report.total_blocks = superblock.total_blocks;
                let result = analyze(dev, &snapshot, superblock.total_blocks, geo);
                report.version = superblock.version;
                report.active_slot = slot;
                report.generation = superblock.generation;
                report.recovered_from_previous = superblock.generation != newest
                    || (report.slot_a.is_none() && block_a[0..8] == MAGIC)
                    || (report.slot_b.is_none() && block_b[0..8] == MAGIC);
                report.inodes_used = result.inodes_used;
                report.reachable_inodes = result.reachable_inodes;
                report.files = result.files;
                report.dirs = result.dirs;
                report.max_depth = result.max_depth;
                report.blocks_used_by_metadata = result.blocks_used_by_metadata;
                report.blocks_used_by_data = result.blocks_used_by_data;
                report.blocks_free_in_bitmap = result.blocks_free_in_bitmap;
                analysis = Some(result);
                break;
            }
            Err(error) => {
                issue(
                    &mut report.issues,
                    "metadata snapshot unreadable",
                    snapshot_base_for(superblock.version, slot),
                    0,
                    format!(
                        "slot {} generation {}: {}",
                        slot,
                        superblock.generation,
                        error.reason()
                    ),
                );
            }
        }
        index += 1;
    }
    if let Some(result) = analysis {
        report.blocks_free_declared = if report.active_slot == 0 {
            report.slot_a.map(|item| item.free_blocks).unwrap_or(0)
        } else {
            report.slot_b.map(|item| item.free_blocks).unwrap_or(0)
        };
        report.issues.extend(result.issues);
    }
    report
}

/// Minimal in-memory block device. Used by the kernel self-test and by the
/// host tests; it can simulate a power loss after a fixed number of sector
/// writes, which is how the crash matrix is exercised.
pub mod ramdisk {
    use super::{BlockDevice, Error, SECTOR_SIZE};
    use alloc::vec;
    use alloc::vec::Vec;

    /// RAM-backed device with optional write-count crash injection.
    pub struct RamDisk {
        data: Vec<u8>,
        writes: usize,
        crash_at: Option<usize>,
        flushes: usize,
    }

    impl RamDisk {
        /// Blank device of `sectors` 512-byte sectors.
        pub fn new(sectors: u64) -> Self {
            Self {
                data: vec![0u8; sectors as usize * SECTOR_SIZE],
                writes: 0,
                crash_at: None,
                flushes: 0,
            }
        }

        /// Copy the media, including the write counter and crash setting.
        pub fn snapshot(&self) -> Self {
            Self {
                data: self.data.clone(),
                writes: self.writes,
                crash_at: self.crash_at,
                flushes: self.flushes,
            }
        }

        /// Accept `count` sector writes, then drop every later write. Reads see
        /// the media as it was at the moment of the simulated power loss.
        pub fn crash_after(&mut self, count: usize) {
            self.crash_at = Some(count);
            self.writes = 0;
        }

        pub fn clear_crash(&mut self) {
            self.crash_at = None;
            self.writes = 0;
        }

        /// Sector writes accepted so far.
        pub fn writes(&self) -> usize {
            self.writes
        }

        pub fn flushes(&self) -> usize {
            self.flushes
        }

        /// Flip one byte, for the malformed-input tests.
        pub fn corrupt(&mut self, lba: u64, offset: usize) {
            let index = lba as usize * SECTOR_SIZE + offset;
            if index < self.data.len() {
                self.data[index] ^= 0x5A;
            }
        }

        /// Overwrite one byte, for the malformed-input tests.
        pub fn poke(&mut self, lba: u64, offset: usize, value: u8) {
            let index = lba as usize * SECTOR_SIZE + offset;
            if index < self.data.len() {
                self.data[index] = value;
            }
        }

        pub fn byte(&self, lba: u64, offset: usize) -> u8 {
            let index = lba as usize * SECTOR_SIZE + offset;
            self.data.get(index).copied().unwrap_or(0)
        }

        pub fn raw(&self) -> &[u8] {
            &self.data
        }
    }

    impl BlockDevice for RamDisk {
        fn sector_count(&self) -> u64 {
            (self.data.len() / SECTOR_SIZE) as u64
        }

        fn read_sector(&mut self, lba: u64, out: &mut [u8]) -> Result<(), Error> {
            if out.len() != SECTOR_SIZE {
                return Err(Error::Io);
            }
            let start = lba as usize * SECTOR_SIZE;
            if start + SECTOR_SIZE > self.data.len() {
                return Err(Error::Io);
            }
            out.copy_from_slice(&self.data[start..start + SECTOR_SIZE]);
            Ok(())
        }

        fn write_sector(&mut self, lba: u64, data: &[u8]) -> Result<(), Error> {
            if data.len() != SECTOR_SIZE {
                return Err(Error::Io);
            }
            let start = lba as usize * SECTOR_SIZE;
            if start + SECTOR_SIZE > self.data.len() {
                return Err(Error::Io);
            }
            if let Some(limit) = self.crash_at {
                if self.writes >= limit {
                    // Power loss: the write never reaches the media.
                    self.writes += 1;
                    return Ok(());
                }
            }
            self.data[start..start + SECTOR_SIZE].copy_from_slice(data);
            self.writes += 1;
            Ok(())
        }

        fn flush(&mut self) -> Result<(), Error> {
            if let Some(limit) = self.crash_at {
                if self.writes >= limit {
                    return Ok(());
                }
            }
            self.flushes += 1;
            Ok(())
        }
    }
}

