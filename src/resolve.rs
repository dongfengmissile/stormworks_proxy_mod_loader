//! Runtime PE64 section, MSVC RTTI vtable, and masked byte-pattern resolution.
//!
//! Works identically against a live loaded module (`from_loaded`) and a raw PE file on disk
//! (`from_file`), so signatures and vtables can be tested offline against a game binary.

use std::slice;

pub struct Section<'a> {
    pub name: [u8; 8],
    pub va: usize,
    pub bytes: &'a [u8],
}

pub struct PeImage<'a> {
    secs: Vec<Section<'a>>,
    /// Base subtracted from 64-bit pointers stored in `.rdata` (live load base in memory,
    /// or `OptionalHeader.ImageBase` for an unmapped file on disk).
    ptr_base: usize,
}

impl<'a> PeImage<'a> {
    /// Parses a PE64 image already mapped into memory at `base`.
    ///
    /// # Safety
    /// `base` must point to a valid mapped PE64 module that stays mapped for `'a`.
    pub unsafe fn from_loaded(base: usize) -> Option<Self> {
        let hdr = slice::from_raw_parts(base as *const u8, 0x1000);
        let (nsec, sec_off, _) = parse_nt_headers(hdr)?;
        let table_end = sec_off.checked_add(nsec.checked_mul(40)?)?;
        let full_hdr = slice::from_raw_parts(base as *const u8, table_end);
        let mut secs = Vec::with_capacity(nsec);
        for i in 0..nsec {
            let s = &full_hdr[sec_off + i * 40..sec_off + (i + 1) * 40];
            let name: [u8; 8] = s[0..8].try_into().ok()?;
            let vsz = u32::from_le_bytes(s[8..12].try_into().ok()?) as usize;
            let va = u32::from_le_bytes(s[12..16].try_into().ok()?) as usize;
            if va != 0 && vsz != 0 {
                let bytes = slice::from_raw_parts((base + va) as *const u8, vsz);
                secs.push(Section { name, va, bytes });
            }
        }
        Some(Self { secs, ptr_base: base })
    }

    /// Parses a raw PE64 file from disk (useful for offline verification tests).
    #[allow(dead_code)]
    pub fn from_file(data: &'a [u8]) -> Option<Self> {
        let (nsec, sec_off, image_base) = parse_nt_headers(data)?;
        let table_end = sec_off.checked_add(nsec.checked_mul(40)?)?;
        if table_end > data.len() {
            return None;
        }
        let mut secs = Vec::with_capacity(nsec);
        for i in 0..nsec {
            let s = &data[sec_off + i * 40..sec_off + (i + 1) * 40];
            let name: [u8; 8] = s[0..8].try_into().ok()?;
            let va = u32::from_le_bytes(s[12..16].try_into().ok()?) as usize;
            let rsz = u32::from_le_bytes(s[16..20].try_into().ok()?) as usize;
            let raw = u32::from_le_bytes(s[20..24].try_into().ok()?) as usize;
            let end = raw.checked_add(rsz)?.min(data.len());
            if va != 0 && raw < end {
                secs.push(Section { name, va, bytes: &data[raw..end] });
            }
        }
        Some(Self { secs, ptr_base: image_base })
    }

    pub fn section(&self, name: &[u8]) -> Option<&Section<'a>> {
        self.secs.iter().find(|s| {
            let trimmed = s.name.split(|&b| b == 0).next().unwrap_or(&[]);
            trimmed == name
        })
    }

    pub fn in_section(&self, name: &[u8], rva: usize) -> bool {
        self.section(name).is_some_and(|s| rva >= s.va && rva < s.va + s.bytes.len())
    }

    pub fn rva_bytes(&self, rva: usize, len: usize) -> Option<&'a [u8]> {
        for s in &self.secs {
            if rva >= s.va {
                let off = rva - s.va;
                if let Some(end) = off.checked_add(len) {
                    if end <= s.bytes.len() {
                        return Some(&s.bytes[off..end]);
                    }
                }
            }
        }
        None
    }

    pub fn read_u32(&self, rva: usize) -> Option<u32> {
        Some(u32::from_le_bytes(self.rva_bytes(rva, 4)?.try_into().ok()?))
    }

    pub fn read_i32(&self, rva: usize) -> Option<i32> {
        Some(i32::from_le_bytes(self.rva_bytes(rva, 4)?.try_into().ok()?))
    }

    pub fn read_u64(&self, rva: usize) -> Option<u64> {
        Some(u64::from_le_bytes(self.rva_bytes(rva, 8)?.try_into().ok()?))
    }

    /// Reads a 64-bit absolute pointer stored at `rva` and converts it to an RVA.
    pub fn read_ptr_rva(&self, rva: usize) -> Option<usize> {
        let ptr = self.read_u64(rva)? as usize;
        ptr.checked_sub(self.ptr_base)
    }

    pub fn cstr(&self, rva: usize) -> Option<&'a [u8]> {
        for s in &self.secs {
            if rva >= s.va && rva < s.va + s.bytes.len() {
                let slice = &s.bytes[rva - s.va..];
                let cap = slice.len().min(256);
                let nul = slice[..cap].iter().position(|&b| b == 0)?;
                return Some(&slice[..nul]);
            }
        }
        None
    }

    /// Resolves a RIP-relative 32-bit signed displacement located at `disp_rva`.
    pub fn rip_target(&self, disp_rva: usize) -> Option<usize> {
        let disp = self.read_i32(disp_rva)? as isize;
        Some(disp_rva.wrapping_add(4).wrapping_add(disp as usize))
    }

    /// Finds the unique MSVC x64 vtable RVA for `class_name` (e.g. `b".?AUfoo@@"`) and
    /// CompleteObjectLocator `col_offset` (0 for primary vtable).
    pub fn find_vtable(&self, class_name: &[u8], col_offset: u32) -> Result<usize, String> {
        let rdata = self.section(b".rdata").ok_or_else(|| "missing .rdata section".to_string())?;
        let d = rdata.bytes;
        let mut cols = Vec::new();
        let mut off = 0usize;
        while off + 24 <= d.len() {
            let sig = u32::from_le_bytes(d[off..off + 4].try_into().unwrap());
            if sig == 1 {
                let c_off = u32::from_le_bytes(d[off + 4..off + 8].try_into().unwrap());
                let td = u32::from_le_bytes(d[off + 12..off + 16].try_into().unwrap()) as usize;
                let self_rva = u32::from_le_bytes(d[off + 20..off + 24].try_into().unwrap()) as usize;
                let rva = rdata.va + off;
                if c_off == col_offset
                    && self_rva == rva
                    && self.in_section(b".data", td)
                    && self.cstr(td + 0x10) == Some(class_name)
                {
                    cols.push(rva);
                }
            }
            off += 4;
        }
        if cols.is_empty() {
            return Err(format!("RTTI COL not found for {}", String::from_utf8_lossy(class_name)));
        }
        let mut vtables = Vec::new();
        let mut q = 0usize;
        while q + 8 <= d.len() {
            let val = u64::from_le_bytes(d[q..q + 8].try_into().unwrap()) as usize;
            if let Some(rva) = val.checked_sub(self.ptr_base) {
                if cols.contains(&rva) {
                    vtables.push(rdata.va + q + 8);
                }
            }
            q += 8;
        }
        match vtables.as_slice() {
            [only] => Ok(*only),
            [] => Err(format!("vtable not found for {}", String::from_utf8_lossy(class_name))),
            many => Err(format!("ambiguous vtable for {} ({} matches)", String::from_utf8_lossy(class_name), many.len())),
        }
    }

    pub fn find_all_aob(&self, pat: &[Option<u8>]) -> Vec<usize> {
        let Some(text) = self.section(b".text") else { return Vec::new() };
        find_in_slice(text.va, text.bytes, pat)
    }

    pub fn find_unique_aob(&self, name: &str, pat: &[Option<u8>]) -> Result<usize, String> {
        let hits = self.find_all_aob(pat);
        match hits.as_slice() {
            [only] => Ok(*only),
            [] => Err(format!("signature not found: {name}")),
            many => Err(format!("ambiguous signature {name} ({} matches)", many.len())),
        }
    }

    pub fn find_in_range(&self, start: usize, len: usize, pat: &[Option<u8>]) -> Vec<usize> {
        let Some(bytes) = self.rva_bytes(start, len) else { return Vec::new() };
        find_in_slice(start, bytes, pat)
    }

    /// Returns all `0xE8 rel32` call targets inside `start..start+len` that land in `.text`.
    pub fn find_e8_calls(&self, start: usize, len: usize) -> Vec<usize> {
        let Some(bytes) = self.rva_bytes(start, len) else { return Vec::new() };
        let mut out = Vec::new();
        for i in 0..bytes.len().saturating_sub(5) {
            if bytes[i] == 0xE8 {
                let disp = i32::from_le_bytes(bytes[i + 1..i + 5].try_into().unwrap()) as isize;
                let tgt = (start + i + 5).wrapping_add(disp as usize);
                if self.in_section(b".text", tgt) {
                    out.push(tgt);
                }
            }
        }
        out
    }
}

fn parse_nt_headers(data: &[u8]) -> Option<(usize, usize, usize)> {
    if data.len() < 0x40 || &data[0..2] != b"MZ" {
        return None;
    }
    let e_lfanew = u32::from_le_bytes(data[0x3c..0x40].try_into().ok()?) as usize;
    let opt = e_lfanew.checked_add(24)?;
    if data.len() < opt + 32 || &data[e_lfanew..e_lfanew + 4] != b"PE\0\0" {
        return None;
    }
    let magic = u16::from_le_bytes(data[opt..opt + 2].try_into().ok()?);
    if magic != 0x20b {
        return None; // PE32+ only
    }
    let nsec = u16::from_le_bytes(data[e_lfanew + 6..e_lfanew + 8].try_into().ok()?) as usize;
    let opt_size = u16::from_le_bytes(data[e_lfanew + 20..e_lfanew + 22].try_into().ok()?) as usize;
    let image_base = u64::from_le_bytes(data[opt + 24..opt + 32].try_into().ok()?) as usize;
    Some((nsec, opt.checked_add(opt_size)?, image_base))
}

fn find_in_slice(base_va: usize, hay: &[u8], pat: &[Option<u8>]) -> Vec<usize> {
    if pat.is_empty() || hay.len() < pat.len() {
        return Vec::new();
    }
    let Some((anchor_idx, anchor_byte)) = pat.iter().enumerate().find_map(|(i, &b)| b.map(|v| (i, v))) else {
        return Vec::new();
    };
    let last = hay.len() - pat.len();
    let mut hits = Vec::new();
    let mut i = 0usize;
    while i <= last {
        if hay[i + anchor_idx] == anchor_byte {
            let mut ok = true;
            for (k, &want) in pat.iter().enumerate() {
                if let Some(b) = want {
                    if hay[i + k] != b {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                hits.push(base_va + i);
            }
        }
        i += 1;
    }
    hits
}
