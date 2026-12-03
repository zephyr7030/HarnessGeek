//! Agent definitions and skills, scanned when a turn starts (agent.md §5; architecture.md §5).
//! A file that does not parse is reported, not skipped silently.

use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub const ALL: &str = "all";
pub(crate) const SKILL_FILE: &str = "SKILL.md";

#[derive(Clone, Debug, PartialEq)]
pub struct AgentDef {
    /// The file stem, which is the agent's identity.
    pub name: String,
    pub description: String,
    pub model: Option<String>,
    pub thinking: Option<bool>,
    /// Tool names, or [ALL].
    pub tools: Vec<String>,
    /// Skill names, or [ALL].
    pub skills: Vec<String>,
    pub workspace: Option<String>,
    pub prompt: String,
    pub builtin: bool,
}

impl AgentDef {
    pub fn allows_tool(&self, name: &str) -> bool {
        self.tools.iter().any(|tool| tool == ALL || tool == name)
    }

    pub fn allows_skill(&self, name: &str) -> bool {
        self.skills
            .iter()
            .any(|skill| skill == ALL || skill == name)
    }
}

#[derive(Deserialize)]
struct AgentHeader {
    name: Option<String>,
    #[serde(default)]
    description: String,
    model: Option<String>,
    thinking: Option<bool>,
    tools: Option<Vec<String>>,
    skills: Option<Vec<String>>,
    workspace: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
pub enum SkillSource {
    Workspace,
    User,
    Builtin,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// The directory holding `SKILL.md`.
    pub dir: PathBuf,
    pub source: SkillSource,
    /// The script, relative to `dir`, that serves `web_search` (architecture.md §4.7).
    pub web_search: Option<String>,
}

#[derive(Deserialize)]
struct SkillHeader {
    name: String,
    #[serde(default)]
    description: String,
    web_search: Option<String>,
}

/// A definition file that could not be used, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub path: PathBuf,
    pub reason: String,
}

/// Agents from the module's `agents/` overlaid by the user's `agents/` (same name wins).
pub fn agents(builtin_dir: &Path, user_dir: &Path) -> (BTreeMap<String, AgentDef>, Vec<Problem>) {
    let mut agents = BTreeMap::new();
    let mut problems = Vec::new();
    for (dir, builtin) in [(builtin_dir, true), (user_dir, false)] {
        for path in files_with_extension(dir, "md") {
            match read_agent(&path, builtin) {
                Ok(agent) => {
                    agents.insert(agent.name.clone(), agent);
                }
                Err(reason) => problems.push(Problem { path, reason }),
            }
        }
    }
    (agents, problems)
}

fn read_agent(path: &Path, builtin: bool) -> Result<AgentDef, String> {
    let name = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or("the file name is not UTF-8")?
        .to_owned();
    let text = fs::read_to_string(path).map_err(|error| error.to_string())?;
    parse_agent(&text, Some(&name), builtin)
}

pub(crate) fn parse_agent(
    text: &str,
    file_name: Option<&str>,
    builtin: bool,
) -> Result<AgentDef, String> {
    let (header, prompt) = split_front_matter(text)?;
    let header: AgentHeader =
        yaml_serde::from_str(header).map_err(|error| format!("front matter: {error}"))?;
    let name = match (file_name, header.name) {
        (Some(name), Some(declared)) if declared != name => {
            return Err(format!("name must match the file name {name:?}"));
        }
        (Some(name), _) => name.to_owned(),
        (None, Some(name)) if !name.is_empty() => name,
        (None, _) => return Err("a new agent needs a name in its front matter".into()),
    };
    let all = || vec![ALL.to_owned()];
    Ok(AgentDef {
        name,
        description: header.description,
        model: header.model,
        thinking: header.thinking,
        tools: header.tools.unwrap_or_else(all),
        skills: header.skills.unwrap_or_else(all),
        workspace: header.workspace,
        prompt: prompt.trim().to_owned(),
        builtin,
    })
}

/// Skills by name from the given roots, highest priority first; a name already found in a
/// higher-priority root hides the same name below it.
pub fn skills(roots: &[(PathBuf, SkillSource)]) -> (Vec<Skill>, Vec<Problem>) {
    let mut found: BTreeMap<String, Skill> = BTreeMap::new();
    let mut problems = Vec::new();
    for (root, source) in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.join(SKILL_FILE).is_file())
            .collect();
        dirs.sort();
        for dir in dirs {
            let path = dir.join(SKILL_FILE);
            match read_skill(&dir, *source) {
                Ok(skill) => {
                    found.entry(skill.name.clone()).or_insert(skill);
                }
                Err(reason) => problems.push(Problem { path, reason }),
            }
        }
    }
    (found.into_values().collect(), problems)
}

fn read_skill(dir: &Path, source: SkillSource) -> Result<Skill, String> {
    let text = fs::read_to_string(dir.join(SKILL_FILE)).map_err(|error| error.to_string())?;
    parse_skill(&text, dir, source)
}

pub(crate) fn parse_skill(text: &str, dir: &Path, source: SkillSource) -> Result<Skill, String> {
    let (header, _) = split_front_matter(text)?;
    let header: SkillHeader =
        yaml_serde::from_str(header).map_err(|error| format!("front matter: {error}"))?;
    if header.name.is_empty() || header.name.contains(['/', '\\']) {
        return Err("name is empty or contains a path separator".into());
    }
    if let Some(script) = &header.web_search
        && (Path::new(script).is_absolute() || script.split(['/', '\\']).any(|part| part == ".."))
    {
        return Err("web_search must be a path inside the skill".into());
    }
    Ok(Skill {
        name: header.name,
        description: header.description.trim().to_owned(),
        dir: dir.to_path_buf(),
        source,
        web_search: header.web_search,
    })
}

/// `---\n<yaml>\n---\n<body>`.
fn split_front_matter(text: &str) -> Result<(&str, &str), String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rest = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))
        .ok_or("the file does not start with a --- front matter")?;
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return Ok((&rest[..offset], &rest[offset + line.len()..]));
        }
        offset += line.len();
    }
    Err("the front matter has no closing ---".into())
}

fn files_with_extension(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|found| found == extension))
        .collect();
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "harnessgeek-catalog-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn user_agents_override_builtin_ones_and_bad_files_are_reported() {
        let base = scratch();
        write(
            &base.join("module/geek.md"),
            "---\nname: geek\ndescription: Default\n---\nBe brief.\n",
        );
        write(
            &base.join("module/coder.md"),
            "---\ndescription: Coder\ntools: [filesystem, command]\nthinking: true\n---\nCode.",
        );
        write(
            &base.join("user/geek.md"),
            "---\nname: geek\nmodel: ds/flash\nworkspace: /sdcard/Scripts\n---\r\nMine.\r\n",
        );
        write(&base.join("user/broken.md"), "no front matter");
        write(&base.join("user/wrong.md"), "---\nname: other\n---\n");
        let (agents, problems) = agents(&base.join("module"), &base.join("user"));
        assert_eq!(agents.keys().collect::<Vec<_>>(), ["coder", "geek"]);
        let geek = &agents["geek"];
        assert!(!geek.builtin);
        assert_eq!(geek.prompt, "Mine.");
        assert_eq!(geek.model.as_deref(), Some("ds/flash"));
        assert!(geek.allows_tool("network"));
        let coder = &agents["coder"];
        assert!(coder.builtin && coder.allows_tool("command") && !coder.allows_tool("network"));
        assert_eq!(coder.thinking, Some(true));
        assert_eq!(problems.len(), 2);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn skills_take_the_highest_priority_root() {
        let base = scratch();
        write(
            &base.join("builtin/toolkit/SKILL.md"),
            "---\nname: toolkit\ndescription: >\n  Toolkit commands\n  and flags.\n---\nbody",
        );
        write(
            &base.join("builtin/search/SKILL.md"),
            "---\nname: search\ndescription: Builtin\n---\n",
        );
        write(
            &base.join("user/search/SKILL.md"),
            "---\nname: search\ndescription: Mine\nweb_search: bin/search.sh\n---\n",
        );
        write(
            &base.join("user/escape/SKILL.md"),
            "---\nname: escape\nweb_search: ../x.sh\n---\n",
        );
        let (skills, problems) = skills(&[
            (base.join("workspace"), SkillSource::Workspace),
            (base.join("user"), SkillSource::User),
            (base.join("builtin"), SkillSource::Builtin),
        ]);
        assert_eq!(
            skills
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            ["search", "toolkit"]
        );
        assert_eq!(skills[0].description, "Mine");
        assert_eq!(skills[0].web_search.as_deref(), Some("bin/search.sh"));
        assert_eq!(skills[1].description, "Toolkit commands and flags.");
        assert_eq!(problems.len(), 1);
        fs::remove_dir_all(base).unwrap();
    }
}
