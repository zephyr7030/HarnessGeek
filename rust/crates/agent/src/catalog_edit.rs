//! Configuration changed by the App. The runtime reads the same files when a new turn starts.

use crate::catalog::{self, SKILL_FILE, Skill, SkillSource};
use crate::images::ATTACHMENT_LIMIT_BYTES;
use base64::Engine;
use contract::{
    AGENT_DELETE, AGENT_READ, AGENT_SAVE, AgentSaveRequest, CatalogDocument, CatalogName,
    ErrorCode, SKILL_DELETE, SKILL_IMPORT_ABORT, SKILL_IMPORT_APPEND, SKILL_IMPORT_BEGIN,
    SKILL_IMPORT_FINISH, SKILL_READ, SkillImportChunk, SkillImportTicket, UuidV4,
};
use domain::DomainError;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

const DEFINITION_LIMIT: usize = 256 * 1024;
const IMPORT_CHUNK_BYTES: usize = 512 * 1024;
const IMPORT_ENTRY_LIMIT: usize = 1024;
const STAGING_DIR: &str = ".harnessgeek-import";

#[derive(Default)]
pub(crate) struct CatalogWrites {
    import: Option<SkillUpload>,
}

struct SkillUpload {
    id: UuidV4,
    bytes: u64,
    files: usize,
}

impl CatalogWrites {
    pub(crate) fn discard_interrupted_import(base: &Path) -> Result<(), DomainError> {
        let skills = base.join("skills");
        if file_exists(&skills)? {
            check_directory(&skills)?;
            discard_stage(&skills.join(STAGING_DIR))?;
        }
        Ok(())
    }

    pub(crate) fn handle(
        &mut self,
        base: &Path,
        module: &Path,
        operation: &str,
        payload: &Value,
    ) -> Option<Result<Value, DomainError>> {
        let agent_files = base.join("agents");
        let skill_files = base.join("skills");
        let stage = skill_files.join(STAGING_DIR);
        let name = || decode::<CatalogName>(payload).map(|input| input.name);
        let ticket = || decode::<SkillImportTicket>(payload).map(|input| input.id);
        Some(match operation {
            AGENT_READ => name().and_then(|name| {
                read_agent(&agent_files, &module.join("agents"), &name).map(|doc| json!(doc))
            }),
            AGENT_SAVE => {
                decode(payload).and_then(|input| save_agent(base, module, &agent_files, input))
            }
            AGENT_DELETE => name().and_then(|name| {
                remove_agent(&agent_files, &name)?;
                Ok(json!({"deleted": true}))
            }),
            SKILL_READ => name().and_then(|name| {
                let skill = find_skill(&skill_files, module, &name)?;
                let text = read_definition(&skill.dir.join(SKILL_FILE))?;
                Ok(json!(CatalogDocument {
                    text,
                    builtin: skill.source == SkillSource::Builtin,
                }))
            }),
            SKILL_DELETE => name().and_then(|name| {
                let skill = find_skill(&skill_files, module, &name)?;
                if skill.source != SkillSource::User {
                    return Err(DomainError::new(
                        ErrorCode::PermissionDenied,
                        "the bundled skill cannot be deleted",
                    ));
                }
                check_directory(&skill_files)?;
                check_directory(&skill.dir)?;
                fs::remove_dir_all(&skill.dir)
                    .map_err(|error| file_error("cannot delete skill", &error))?;
                Ok(json!({"deleted": true}))
            }),
            SKILL_IMPORT_BEGIN => self.begin(base, &skill_files, &stage),
            SKILL_IMPORT_APPEND => decode(payload).and_then(|chunk| self.append(&stage, chunk)),
            SKILL_IMPORT_FINISH => ticket().and_then(|id| self.finish(&skill_files, &stage, &id)),
            SKILL_IMPORT_ABORT => ticket().and_then(|id| {
                if self.import.as_ref().is_some_and(|upload| upload.id == id) {
                    self.import = None;
                    discard_stage(&stage)?;
                }
                Ok(json!({"aborted": true}))
            }),
            _ => return None,
        })
    }

    fn begin(&mut self, base: &Path, skills: &Path, stage: &Path) -> Result<Value, DomainError> {
        self.import = None;
        ensure_directory(base, skills)?;
        discard_stage(stage)?;
        ensure_directory(base, &stage.join("files"))?;
        let id = UuidV4::parse(uuid::Uuid::new_v4().hyphenated().to_string())
            .map_err(|_| DomainError::new(ErrorCode::InternalError, "cannot create upload id"))?;
        let ticket = json!(SkillImportTicket { id: id.clone() });
        self.import = Some(SkillUpload {
            id,
            bytes: 0,
            files: 0,
        });
        Ok(ticket)
    }

    fn append(&mut self, stage: &Path, chunk: SkillImportChunk) -> Result<Value, DomainError> {
        let upload = self
            .import
            .as_mut()
            .filter(|upload| upload.id == chunk.id)
            .ok_or_else(upload_missing)?;
        let result = Self::append_file(upload, stage, chunk);
        if result.is_err() {
            self.import = None;
            if let Err(error) = discard_stage(stage) {
                eprintln!("harnessgeekd: cannot clear failed skill upload: {error}");
            }
        }
        result
    }

    fn append_file(
        upload: &mut SkillUpload,
        stage: &Path,
        chunk: SkillImportChunk,
    ) -> Result<Value, DomainError> {
        let relative = archive_path(&chunk.path)?;
        let data = base64::engine::general_purpose::STANDARD
            .decode(chunk.data)
            .map_err(|_| DomainError::invalid("skill data is not base64"))?;
        if data.len() > IMPORT_CHUNK_BYTES
            || upload.bytes + data.len() as u64 > ATTACHMENT_LIMIT_BYTES
        {
            return Err(DomainError::new(
                ErrorCode::ResourceLimit,
                "the skill exceeds the upload size limit",
            ));
        }
        let target = stage.join("files").join(&relative);
        check_directory(stage)?;
        let files = stage.join("files");
        check_directory(&files)?;
        let parent = target.parent().expect("a skill file is inside the upload");
        let mut file = if chunk.offset == 0 {
            if upload.files >= IMPORT_ENTRY_LIMIT {
                return Err(DomainError::new(
                    ErrorCode::ResourceLimit,
                    "the skill has too many files",
                ));
            }
            ensure_directory(&files, parent)?;
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)
                .map_err(|error| {
                    file_error(
                        "cannot create a skill file; archive entries must be unique",
                        &error,
                    )
                })?;
            upload.files += 1;
            file
        } else {
            check_parents(&files, parent)?;
            let size = regular_file(&target)?.len();
            if size != chunk.offset || data.is_empty() {
                return Err(DomainError::invalid(
                    "the skill upload offset does not match the file",
                ));
            }
            OpenOptions::new()
                .append(true)
                .open(&target)
                .map_err(|error| file_error("cannot reopen staged skill file", &error))?
        };
        file.write_all(&data)
            .map_err(|error| file_error("cannot write staged skill file", &error))?;
        upload.bytes += data.len() as u64;
        Ok(json!({"offset": chunk.offset + data.len() as u64}))
    }

    fn finish(&mut self, skills: &Path, stage: &Path, id: &UuidV4) -> Result<Value, DomainError> {
        if self.import.as_ref().is_none_or(|upload| &upload.id != id) {
            return Err(upload_missing());
        }
        self.import = None;
        let result = install_skill(skills, &stage.join("files"));
        if let Err(error) = discard_stage(stage) {
            eprintln!("harnessgeekd: cannot clean staged skill import: {error}");
            result.and(Err(error))
        } else {
            result
        }
    }
}

fn save_agent(
    base: &Path,
    module: &Path,
    user_files: &Path,
    input: AgentSaveRequest,
) -> Result<Value, DomainError> {
    check_text_size(&input.text)?;
    let agent = catalog::parse_agent(
        &input.text,
        input.original.as_ref().map(|source| source.name.as_str()),
        false,
    )
    .map_err(|reason| definition_error("invalid agent definition", reason))?;
    let file_name = agent_file_name(&agent.name)?;
    let builtin = module.join("agents");
    if let Some(source) = input.original {
        let current = read_agent(user_files, &builtin, &source.name)?;
        if current.builtin != source.document.builtin || current.text != source.document.text {
            return Err(DomainError::new(
                ErrorCode::RevisionConflict,
                "the agent changed after it was opened",
            ));
        }
    } else if file_exists(&user_files.join(&file_name))? || file_exists(&builtin.join(&file_name))?
    {
        return Err(DomainError::new(
            ErrorCode::AlreadyExists,
            "an agent already has this name",
        ));
    }
    ensure_directory(base, user_files)?;
    persistence::atomic_replace_bytes(user_files, &file_name, input.text.as_bytes())?;
    Ok(json!({"name": agent.name}))
}

fn read_agent(
    user_files: &Path,
    builtin_files: &Path,
    name: &str,
) -> Result<CatalogDocument, DomainError> {
    let file_name = agent_file_name(name)?;
    let user = user_files.join(&file_name);
    if file_exists(&user)? {
        check_directory(user_files)?;
        Ok(CatalogDocument {
            text: read_definition(&user)?,
            builtin: false,
        })
    } else {
        check_directory(builtin_files)?;
        Ok(CatalogDocument {
            text: read_definition(&builtin_files.join(file_name))?,
            builtin: true,
        })
    }
}

fn remove_agent(user_files: &Path, name: &str) -> Result<(), DomainError> {
    let file_name = agent_file_name(name)?;
    check_directory(user_files)?;
    let file = user_files.join(file_name);
    regular_file(&file)?;
    fs::remove_file(file).map_err(|error| file_error("cannot delete user agent", &error))
}

fn find_skill(skills: &Path, module: &Path, name: &str) -> Result<Skill, DomainError> {
    let (found, _) = catalog::skills(&[
        (skills.to_path_buf(), SkillSource::User),
        (module.join("skills"), SkillSource::Builtin),
    ]);
    let skill = found
        .into_iter()
        .find(|skill| skill.name == name)
        .ok_or_else(|| DomainError::new(ErrorCode::NotFound, "the skill does not exist"))?;
    check_directory(skill.dir.parent().expect("skill has a source directory"))?;
    check_directory(&skill.dir)?;
    Ok(skill)
}

fn install_skill(skills: &Path, files: &Path) -> Result<Value, DomainError> {
    check_directory(skills)?;
    check_directory(files.parent().expect("staged files have a parent"))?;
    check_directory(files)?;
    let root = if file_exists(&files.join(SKILL_FILE))? {
        files.to_path_buf()
    } else {
        let mut entries = fs::read_dir(files)
            .map_err(|error| file_error("cannot list imported skill", &error))?;
        let Some(entry) = entries.next() else {
            return Err(DomainError::invalid("the import does not contain SKILL.md"));
        };
        let entry =
            entry.map_err(|error| file_error("cannot read imported skill directory", &error))?;
        if entries.next().is_some() {
            return Err(DomainError::invalid(
                "the archive must contain one skill with SKILL.md",
            ));
        }
        check_directory(&entry.path())?;
        entry.path()
    };
    let text = read_definition(&root.join(SKILL_FILE))?;
    let skill = catalog::parse_skill(&text, &root, SkillSource::User)
        .map_err(|reason| definition_error("invalid SKILL.md", reason))?;
    validate_import_header(&skill)?;
    let target = skills.join(&skill.name);
    let (existing, _) = catalog::skills(&[(skills.to_path_buf(), SkillSource::User)]);
    if file_exists(&target)? || existing.iter().any(|existing| existing.name == skill.name) {
        return Err(DomainError::new(
            ErrorCode::AlreadyExists,
            "a user skill already has this name",
        ));
    }
    fs::rename(root, target)
        .map_err(|error| file_error("cannot install imported skill", &error))?;
    Ok(json!({"name": skill.name}))
}

// https://agentskills.io/specification#frontmatter
fn validate_import_header(skill: &Skill) -> Result<(), DomainError> {
    let name = &skill.name;
    if !valid_segment(name)
        || name.chars().count() > 64
        || name.starts_with('-')
        || name.ends_with('-')
        || name.contains("--")
        || name.chars().any(|character| {
            character != '-' && (!character.is_alphanumeric() || character.is_uppercase())
        })
    {
        return Err(DomainError::invalid(
            "the skill name must use lowercase letters, numbers and single hyphens (up to 64 characters)",
        ));
    }
    if skill.description.is_empty() || skill.description.chars().count() > 1024 {
        return Err(DomainError::invalid(
            "the skill needs a description of 1 to 1024 characters",
        ));
    }
    Ok(())
}

fn valid_segment(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 240
        && !matches!(name, "." | "..")
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

fn agent_file_name(name: &str) -> Result<String, DomainError> {
    if !valid_segment(name) {
        return Err(DomainError::invalid(
            "the agent name is not a valid file name",
        ));
    }
    Ok(format!("{name}.md"))
}

fn archive_path(raw: &str) -> Result<PathBuf, DomainError> {
    if raw.len() > 2048 || !raw.split('/').all(valid_segment) {
        return Err(DomainError::invalid(
            "the archive contains an invalid file path",
        ));
    }
    Ok(PathBuf::from(raw))
}

fn read_definition(path: &Path) -> Result<String, DomainError> {
    regular_file(path)?;
    let mut text = String::new();
    File::open(path)
        .and_then(|file| {
            file.take(DEFINITION_LIMIT as u64 + 1)
                .read_to_string(&mut text)
        })
        .map_err(|error| file_error("cannot read the definition as UTF-8", &error))?;
    check_text_size(&text)?;
    Ok(text)
}

fn check_text_size(text: &str) -> Result<(), DomainError> {
    if text.len() > DEFINITION_LIMIT {
        return Err(DomainError::new(
            ErrorCode::ResourceLimit,
            "the definition is larger than 256 KiB",
        ));
    }
    Ok(())
}

fn ensure_directory(base: &Path, directory: &Path) -> Result<(), DomainError> {
    let relative = directory
        .strip_prefix(base)
        .map_err(|_| DomainError::invalid("catalog path is outside its directory"))?;
    let mut parent = base.to_path_buf();
    for component in relative.components() {
        let next = parent.join(component);
        if !file_exists(&next)? {
            persistence::create_canonical_directory(&parent, &next)?;
        }
        check_directory(&next)?;
        parent = next;
    }
    Ok(())
}

fn check_parents(base: &Path, directory: &Path) -> Result<(), DomainError> {
    for ancestor in directory.ancestors().take_while(|path| *path != base) {
        check_directory(ancestor)?;
    }
    Ok(())
}

fn check_directory(path: &Path) -> Result<(), DomainError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| file_error("cannot open catalog directory", &error))?;
    if !metadata.is_dir() {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "catalog directory must be a regular directory",
        ));
    }
    Ok(())
}

fn regular_file(path: &Path) -> Result<fs::Metadata, DomainError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| file_error("cannot open catalog file", &error))?;
    if !metadata.is_file() {
        return Err(DomainError::new(
            ErrorCode::PermissionDenied,
            "catalog file must be a regular file",
        ));
    }
    Ok(metadata)
}

fn file_exists(path: &Path) -> Result<bool, DomainError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(file_error("cannot check catalog path", &error)),
    }
}

fn discard_stage(path: &Path) -> Result<(), DomainError> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(file_error("cannot clear staged skill files", &error)),
    }
}

fn decode<T: DeserializeOwned>(payload: &Value) -> Result<T, DomainError> {
    serde_json::from_value(payload.clone())
        .map_err(|_| DomainError::invalid("invalid catalog request"))
}

fn upload_missing() -> DomainError {
    DomainError::new(ErrorCode::NotFound, "the skill upload has ended")
}

fn definition_error(reason: &'static str, detail: String) -> DomainError {
    let mut error = DomainError::invalid(reason);
    error.peer_reason = Some(detail);
    error
}

fn file_error(reason: &'static str, error: &std::io::Error) -> DomainError {
    let code = match error.kind() {
        ErrorKind::NotFound => ErrorCode::NotFound,
        ErrorKind::AlreadyExists => ErrorCode::AlreadyExists,
        _ => ErrorCode::IoError,
    };
    DomainError::os(code, reason, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "harnessgeek-catalog-edit-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(dir.join("module/agents")).unwrap();
        fs::create_dir_all(dir.join("data")).unwrap();
        dir
    }

    #[test]
    fn overrides_keep_the_builtin_and_stale_edits_cannot_overwrite_newer_text() {
        let dir = scratch();
        let module = dir.join("module");
        let base = dir.join("data");
        let builtin = "---\nname: geek\n---\nBuiltin\n";
        let changed = "---\nname: geek\n---\nCustom\n";
        let response = json!({"name": "geek"});
        fs::write(module.join("agents/geek.md"), builtin).unwrap();
        let mut writes = CatalogWrites::default();
        let mut call = |op, payload: Value| writes.handle(&base, &module, op, &payload).unwrap();
        let document = call(AGENT_READ, response.clone()).unwrap();
        assert_eq!(document, json!({"text": builtin, "builtin": true}));
        let edit = json!({"original":{"name":"geek","document":document}, "text":changed});
        assert_eq!(call(AGENT_SAVE, edit.clone()).unwrap(), response);
        assert_eq!(
            call(AGENT_READ, response.clone()).unwrap(),
            json!({"text": changed, "builtin": false})
        );
        assert_eq!(
            call(AGENT_SAVE, edit).unwrap_err().code,
            ErrorCode::RevisionConflict
        );
        assert_eq!(
            fs::read_to_string(module.join("agents/geek.md")).unwrap(),
            builtin
        );

        assert!(
            call(
                AGENT_SAVE,
                json!({"text":"---\nname: new-agent\n---\nNew\n"})
            )
            .is_ok()
        );
        assert_eq!(
            call(
                AGENT_SAVE,
                json!({"text":"---\nname: ../outside\n---\nBad\n"})
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidArgument,
        );
        call(AGENT_DELETE, response.clone()).unwrap();
        assert_eq!(call(AGENT_READ, response).unwrap()["text"], builtin);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn skill_import_installs_complete_files_and_cleans_failed_and_abandoned_uploads() {
        let dir = scratch();
        let module = dir.join("module");
        let base = dir.join("data");
        let skills = base.join("skills");
        let mut writes = CatalogWrites::default();
        let mut call = |op, payload: Value| writes.handle(&base, &module, op, &payload).unwrap();
        let upload = |ticket: &Value, path: &str, offset: usize, bytes: &[u8]| {
            json!({"id": ticket["id"], "path":path, "offset":offset,
                   "data": base64::engine::general_purpose::STANDARD.encode(bytes)})
        };
        let doc = b"---\nname: sample\ndescription: Import example\n---\nTest\n";
        let first = call(SKILL_IMPORT_BEGIN, json!({})).unwrap();
        call(
            SKILL_IMPORT_APPEND,
            upload(&first, "wrapper/SKILL.md", 0, &doc[..16]),
        )
        .unwrap();
        call(
            SKILL_IMPORT_APPEND,
            upload(&first, "wrapper/SKILL.md", 16, &doc[16..]),
        )
        .unwrap();
        call(
            SKILL_IMPORT_APPEND,
            upload(&first, "wrapper/reference/a.txt", 0, b"reference"),
        )
        .unwrap();
        assert!(!skills.join("sample").exists());
        assert_eq!(
            call(SKILL_IMPORT_FINISH, first).unwrap(),
            json!({"name": "sample"})
        );
        assert!(!skills.join(STAGING_DIR).exists());
        assert_eq!(
            fs::read(skills.join("sample/reference/a.txt")).unwrap(),
            b"reference"
        );
        assert_eq!(
            call(SKILL_READ, json!({"name":"sample"})).unwrap()["text"],
            std::str::from_utf8(doc).unwrap()
        );

        let duplicate = call(SKILL_IMPORT_BEGIN, json!({})).unwrap();
        call(SKILL_IMPORT_APPEND, upload(&duplicate, SKILL_FILE, 0, doc)).unwrap();
        assert_eq!(
            call(SKILL_IMPORT_FINISH, duplicate).unwrap_err().code,
            ErrorCode::AlreadyExists
        );
        assert!(skills.join("sample/reference/a.txt").exists());

        let unsafe_path = call(SKILL_IMPORT_BEGIN, json!({})).unwrap();
        assert_eq!(
            call(
                SKILL_IMPORT_APPEND,
                upload(&unsafe_path, "../outside", 0, b"x")
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidArgument
        );
        assert_eq!(
            call(SKILL_IMPORT_FINISH, unsafe_path).unwrap_err().code,
            ErrorCode::NotFound
        );
        assert!(!skills.join(STAGING_DIR).exists());

        let partial = call(SKILL_IMPORT_BEGIN, json!({})).unwrap();
        call(
            SKILL_IMPORT_APPEND,
            upload(&partial, SKILL_FILE, 0, b"partial"),
        )
        .unwrap();
        CatalogWrites::discard_interrupted_import(&base).unwrap();
        assert!(!skills.join(STAGING_DIR).exists());

        call(SKILL_DELETE, json!({"name":"sample"})).unwrap();
        assert!(!skills.join("sample").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
