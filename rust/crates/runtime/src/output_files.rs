use contract::{ErrorCode, FileTarget, FileTargetType, UuidV4};
use domain::DomainError;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

pub const OUTPUT_FILE_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone)]
pub struct OutputFiles {
    directory: PathBuf,
}

#[derive(Clone, Copy)]
pub enum OutputKind {
    Stdout,
    Stderr,
    Capture,
    Packet,
}

impl OutputKind {
    const ALL: [Self; 4] = [Self::Stdout, Self::Stderr, Self::Capture, Self::Packet];

    fn extension(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
            Self::Capture => "pcap",
            Self::Packet => "packet",
        }
    }
}

impl OutputFiles {
    pub fn new(data_root: &Path) -> Self {
        Self {
            directory: data_root.join("tmp").join("outputs"),
        }
    }

    pub fn target(&self, id: &UuidV4, kind: OutputKind) -> Result<FileTarget, DomainError> {
        let name = format!("{id}.{}", kind.extension());
        let path = self.directory.join(name);
        let value = path.to_str().ok_or_else(|| {
            DomainError::new(ErrorCode::InternalError, "output file path is not UTF-8")
        })?;
        Ok(FileTarget {
            target_type: FileTargetType::Path,
            value: value.to_owned(),
        })
    }

    pub fn write(&self, id: &UuidV4, kind: OutputKind, bytes: &[u8]) -> Result<(), DomainError> {
        let target = self.target(id, kind)?;
        let destination = Path::new(&target.value);
        for dir in [
            self.directory.parent().expect("output parent"),
            &self.directory,
        ] {
            private_directory(dir).map_err(file_error)?;
        }
        let temporary = destination.with_extension(format!("{}.tmp", kind.extension()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary).map_err(file_error)?;
        let result = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        let result = result.and_then(|()| fs::rename(&temporary, destination));
        if let Err(error) = result {
            fs::remove_file(&temporary).map_err(file_error)?;
            return Err(file_error(error));
        }
        Ok(())
    }

    pub fn discard(&self, id: &UuidV4, kind: OutputKind) -> Result<(), DomainError> {
        let target = self.target(id, kind)?;
        fs::remove_file(target.value).map_err(file_error)
    }

    pub fn read_packet(&self, target: &FileTarget, limit: usize) -> Result<Vec<u8>, DomainError> {
        let path = Path::new(&target.value);
        if target.target_type != FileTargetType::Path
            || path.parent() != Some(self.directory.as_path())
            || path.extension().and_then(|ext| ext.to_str()) != Some(OutputKind::Packet.extension())
            || !path
                .file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(|name| UuidV4::parse(name).is_ok())
        {
            return Err(DomainError::invalid(
                "packet_file must name a file returned by network.packet build",
            ));
        }
        check_directory(self.directory.parent().expect("output parent")).map_err(file_error)?;
        check_directory(&self.directory).map_err(file_error)?;
        read_regular_file(path, limit, true)
    }

    pub fn remove_expired(
        &self,
        now: SystemTime,
        max_age: Duration,
    ) -> Result<Option<SystemTime>, DomainError> {
        for dir in [
            self.directory.parent().expect("output parent"),
            &self.directory,
        ] {
            match check_directory(dir) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(file_error(error)),
            }
        }
        let mut next = None;
        for entry in fs::read_dir(&self.directory).map_err(file_error)? {
            let entry = entry.map_err(file_error)?;
            let name = entry.file_name();
            if !name.to_str().is_some_and(is_managed_file_name) {
                continue;
            }
            match entry.file_type() {
                Ok(kind) if kind.is_file() => {}
                Ok(_) => continue,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(file_error(error)),
            }
            let modified = match entry.metadata().and_then(|metadata| metadata.modified()) {
                Ok(modified) => modified,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(file_error(error)),
            };
            let expiry = modified
                .checked_add(max_age)
                .ok_or_else(|| DomainError::invalid("output file expiry is out of bounds"))?;
            if expiry <= now {
                match fs::remove_file(entry.path()) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(file_error(error)),
                }
            } else {
                next = Some(next.map_or(expiry, |current: SystemTime| current.min(expiry)));
            }
        }
        Ok(next)
    }
}

pub fn read_regular_file(
    path: &Path,
    limit: usize,
    no_follow: bool,
) -> Result<Vec<u8>, DomainError> {
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags};
        let mut flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        if no_follow {
            flags |= OFlags::NOFOLLOW;
        }
        File::from(
            rustix::fs::open(path, flags, Mode::empty())
                .map_err(|error| file_error(error.into()))?,
        )
    };
    #[cfg(not(unix))]
    let file = {
        if no_follow && fs::symlink_metadata(path).map_err(file_error)?.is_symlink() {
            return Err(DomainError::invalid(
                "output source cannot be a symbolic link",
            ));
        }
        File::open(path).map_err(file_error)?
    };
    let metadata = file.metadata().map_err(file_error)?;
    if !metadata.is_file() {
        return Err(DomainError::invalid("output source is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(file_error)?;
    if bytes.len() > limit {
        return Err(DomainError::new(
            ErrorCode::ResourceLimit,
            "output file exceeds the read bound",
        ));
    }
    Ok(bytes)
}

fn is_managed_file_name(name: &str) -> bool {
    let name = name.strip_suffix(".tmp").unwrap_or(name);
    name.split_once('.').is_some_and(|(id, extension)| {
        UuidV4::parse(id).is_ok()
            && OutputKind::ALL
                .iter()
                .any(|kind| kind.extension() == extension)
    })
}

fn private_directory(path: &Path) -> io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => check_directory(path),
        Err(error) => Err(error),
    }
}

fn check_directory(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        Ok(())
    } else {
        Err(io::Error::other("output directory is not a directory"))
    }
}

fn file_error(error: io::Error) -> DomainError {
    let code = match error.kind() {
        io::ErrorKind::NotFound => ErrorCode::NotFound,
        io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
        _ => ErrorCode::IoError,
    };
    DomainError::os(code, "output file I/O failed", &error)
}

fn json_char_size(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        '\0'..='\u{1f}' => 6,
        _ => ch.len_utf8(),
    }
}

pub(crate) fn json_string_prefix(text: &str, byte_limit: usize, budget: usize) -> &str {
    let mut used = 0;
    let mut end = 0;
    for ch in text.chars() {
        used += json_char_size(ch);
        if used > budget || end + ch.len_utf8() > byte_limit {
            break;
        }
        end += ch.len_utf8();
    }
    &text[..end]
}

pub(crate) fn json_string_suffix(text: &str, byte_limit: usize, budget: usize) -> &str {
    let mut used = 0;
    let mut length = 0;
    for ch in text.chars().rev() {
        used += json_char_size(ch);
        if used > budget || length + ch.len_utf8() > byte_limit {
            break;
        }
        length += ch.len_utf8();
    }
    &text[text.len() - length..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_expires_managed_files_and_schedules_the_next_expiry() {
        let root =
            std::env::temp_dir().join(format!("harnessgeek-output-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let outputs = OutputFiles::new(&root);
        let id = UuidV4::parse("78c73651-5a05-4b31-8fe2-c3354605c450").unwrap();
        outputs.write(&id, OutputKind::Stdout, b"expired").unwrap();
        outputs.write(&id, OutputKind::Packet, b"current").unwrap();
        let expired = outputs.target(&id, OutputKind::Stdout).unwrap().value;
        let current = outputs.target(&id, OutputKind::Packet).unwrap();
        let current_time = fs::metadata(&current.value).unwrap().modified().unwrap();
        let old_time = current_time - OUTPUT_FILE_LIFETIME;
        let staged = Path::new(&expired).with_extension("stderr.tmp");
        let unrelated = outputs.directory.join("user.pcap");
        for path in [Path::new(&expired), &staged, &unrelated] {
            let file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)
                .unwrap();
            file.set_modified(old_time).unwrap();
        }

        assert_eq!(
            outputs
                .remove_expired(current_time, OUTPUT_FILE_LIFETIME)
                .unwrap(),
            Some(current_time + OUTPUT_FILE_LIFETIME),
        );
        assert!(!Path::new(&expired).exists());
        assert!(!staged.exists());
        assert!(unrelated.exists());
        assert_eq!(outputs.read_packet(&current, 32).unwrap(), b"current");
        fs::remove_dir_all(&root).unwrap();
    }
}
