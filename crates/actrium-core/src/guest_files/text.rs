use super::{CHUNK, Error, InsertAt, Result};
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, Write};
use std::time::Instant;

fn invalid(message: &'static str) -> Error {
    io::Error::new(io::ErrorKind::InvalidInput, message).into()
}

// Quotas apply to private storage only. Original files are bounded by the
// file system and the time remaining on the Host request.
#[derive(Clone, Copy)]
pub(super) enum Policy {
    Stored(u64),
    Reference(Instant),
}

impl Policy {
    pub(super) fn check_deadline(self) -> io::Result<()> {
        if let Self::Reference(deadline) = self
            && Instant::now() >= deadline
        {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Original file edit timed out",
            ));
        }
        Ok(())
    }

    fn check_size(self, size: u64) -> Result<()> {
        if let Self::Stored(limit) = self
            && size > limit
        {
            return Err(Error::QuotaExceeded);
        }
        Ok(())
    }
}

// Check at buffer flushes as well as on input. A single chunk can expand
// into many writes during replace-all.
struct Destination {
    file: File,
    policy: Policy,
    #[cfg(windows)]
    directory: Vec<u16>,
}

// Leave 5% free on small volumes and 1 GiB on larger ones.
fn check_space(capacity: u64, available: u64, bytes: u64) -> io::Result<()> {
    let reserve = (capacity / 20).min(1 << 30);
    if bytes > available.saturating_sub(reserve) {
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            "Not enough free space to stage the original file edit",
        ));
    }
    Ok(())
}

impl Destination {
    #[cfg(target_os = "macos")]
    fn check_space(&self, bytes: u64) -> io::Result<()> {
        let stats = rustix::fs::fstatvfs(&self.file)?;
        check_space(
            stats.f_blocks.saturating_mul(stats.f_frsize),
            stats.f_bavail.saturating_mul(stats.f_frsize),
            bytes,
        )
    }

    #[cfg(windows)]
    fn check_space(&self, bytes: u64) -> io::Result<()> {
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let (mut available, mut capacity) = (0, 0);
        // SAFETY: directory is NUL-terminated and the outputs live through the call.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                self.directory.as_ptr(),
                &mut available,
                &mut capacity,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        check_space(capacity, available, bytes)
    }
}

impl Write for Destination {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.policy.check_deadline()?;
        if let Policy::Reference(_) = self.policy {
            // Query the staging volume on each buffered write, including replace-all expansion.
            self.check_space(bytes.len() as u64)?;
        }
        self.file.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.policy.check_deadline()?;
        self.file.flush()
    }
}

// The visitor consumes complete characters, leaving at most one partial match.
// Up to three additional bytes may belong to an incomplete UTF-8 character.
fn scan(
    source: &mut File,
    mut remaining: u64,
    overlap: usize,
    policy: Policy,
    mut visit: impl FnMut(&str, bool) -> Result<usize>,
) -> Result<()> {
    let mut buffer = vec![0; CHUNK + overlap + 3];
    let mut pending = 0;
    while remaining > 0 {
        policy.check_deadline()?;
        let count = remaining.min(CHUNK as u64) as usize;
        let end = pending + count;
        source.read_exact(&mut buffer[pending..end])?;
        remaining -= count as u64;
        let bytes = &buffer[..end];
        let text = match str::from_utf8(bytes) {
            Ok(text) => text,
            Err(e) if e.error_len().is_none() && remaining > 0 => {
                str::from_utf8(&bytes[..e.valid_up_to()]).map_err(|_| Error::Invalid)?
            }
            Err(_) => return Err(invalid("The file is not valid UTF-8")),
        };
        if text.contains('\0') {
            return Err(Error::Invalid);
        }
        let consumed = visit(text, remaining == 0)?;
        pending = end - consumed;
        buffer.copy_within(consumed..end, 0);
    }
    Ok(())
}

pub(super) struct Output {
    writer: BufWriter<Destination>,
}

impl Output {
    pub(super) fn new(file: File, policy: Policy, _path: &std::path::Path) -> Result<Self> {
        #[cfg(windows)]
        let directory = {
            use std::os::windows::ffi::OsStrExt;
            let parent = _path.parent().ok_or(Error::Invalid)?;
            parent.as_os_str().encode_wide().chain([0]).collect()
        };
        let destination = Destination {
            file,
            policy,
            #[cfg(windows)]
            directory,
        };
        Ok(Self {
            writer: BufWriter::with_capacity(CHUNK, destination),
        })
    }

    pub(super) fn finish(mut self) -> Result<u64> {
        self.writer.flush()?;
        Ok(self.writer.get_ref().file.metadata()?.len())
    }

    pub(super) fn rewrite(&mut self, source: &mut File, size: u64, text: &str) -> Result<()> {
        let policy = self.writer.get_ref().policy;
        policy.check_size(text.len() as u64)?;
        scan(source, size, 0, policy, |part, _| Ok(part.len()))?;
        self.writer.write_all(text.as_bytes())?;
        Ok(())
    }

    pub(super) fn replace(
        &mut self,
        source: &mut File,
        size: u64,
        old: &str,
        new: &str,
        all: bool,
    ) -> Result<usize> {
        let mut count = 0;
        let mut projected = size;
        let policy = self.writer.get_ref().policy;
        scan(source, size, old.len(), policy, |text, last| {
            let mut cursor = 0;
            for (index, _) in text.match_indices(old) {
                if !all && count != 0 {
                    return Err(invalid("Multiple matches"));
                }
                if let Policy::Stored(_) = policy {
                    projected = projected - old.len() as u64 + new.len() as u64;
                    if new.len() >= old.len() {
                        policy.check_size(projected)?;
                    }
                }
                self.writer.write_all(&text.as_bytes()[cursor..index])?;
                self.writer.write_all(new.as_bytes())?;
                cursor = index + old.len();
                count += 1;
            }
            // A later chunk can only complete a match starting in this suffix.
            let end = if last {
                text.len()
            } else {
                text.ceil_char_boundary(text.len().saturating_sub(old.len() - 1))
                    .max(cursor)
            };
            self.writer.write_all(&text.as_bytes()[cursor..end])?;
            Ok(end)
        })?;
        if count == 0 {
            return Err(invalid("Text not found"));
        }
        policy.check_size(projected)?;
        Ok(count)
    }

    pub(super) fn insert(
        &mut self,
        source: &mut File,
        size: u64,
        at: InsertAt,
        content: &str,
    ) -> Result<()> {
        let policy = self.writer.get_ref().policy;
        let (offset, newline, separate) = insertion_point(source, size, at, policy)?;
        let prefix = if separate { newline } else { "" };
        let suffix = if content.ends_with('\n') { "" } else { newline };
        policy.check_size(size + (prefix.len() + content.len() + suffix.len()) as u64)?;
        source.rewind()?;
        self.copy(source, offset)?;
        self.writer.write_all(prefix.as_bytes())?;
        self.writer.write_all(content.as_bytes())?;
        self.writer.write_all(suffix.as_bytes())?;
        self.copy(source, size - offset)
    }

    fn copy(&mut self, source: &mut File, size: u64) -> Result<()> {
        if io::copy(&mut source.take(size), &mut self.writer)? != size {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

fn insertion_point(
    source: &mut File,
    size: u64,
    at: InsertAt,
    policy: Policy,
) -> Result<(u64, &'static str, bool)> {
    let mut bom = 0;
    let mut pos = 0;
    let mut previous = None;
    let mut newline = None;
    let mut target = match at {
        InsertAt::After(line) => line.get(),
        _ => 0,
    };
    let mut offset = None;
    scan(source, size, 0, policy, |text, _| {
        if pos == 0 && text.starts_with('\u{feff}') {
            bom = 3;
        }
        for (i, _) in text.match_indices('\n') {
            let before = if i == 0 {
                previous
            } else {
                Some(text.as_bytes()[i - 1])
            };
            newline.get_or_insert(if before == Some(b'\r') { "\r\n" } else { "\n" });
            if target == 0 {
                break;
            }
            target -= 1;
            if target == 0 {
                offset = Some(pos + i as u64 + 1);
                break;
            }
        }
        pos += text.len() as u64;
        previous = text.as_bytes().last().copied();
        Ok(text.len())
    })?;
    let unterminated = size > bom && previous != Some(b'\n');
    let index = match at {
        InsertAt::Start => bom,
        InsertAt::End => size,
        InsertAt::After(_) if target == 1 && unterminated => size,
        InsertAt::After(_) => offset.ok_or_else(|| invalid("Line past end of file"))?,
    };
    Ok((
        index,
        newline.unwrap_or("\n"),
        index == size && unterminated,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_writes_preserve_volume_headroom() {
        let gib = 1_u64 << 30;
        let chunk = CHUNK as u64;
        for (volume, reserve) in [(100 * gib, gib), (gib, gib / 20)] {
            check_space(volume, reserve + chunk, chunk).unwrap();
            let error = check_space(volume, reserve + chunk - 1, chunk).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::StorageFull);
            assert!(check_space(volume, 0, 1).is_err());
        }
    }
}
