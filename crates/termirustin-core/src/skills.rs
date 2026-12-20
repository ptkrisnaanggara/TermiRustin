//! Agent skills bundled with TermiRustin, and installing them into the
//! skills directory of a coding agent (Claude Code, Codex, OpenCode, …).
//!
//! A skill is a folder with a `SKILL.md`; an agent loads every folder in its
//! skills directory. The bundled copies are pinned to one upstream commit and
//! written unchanged. TermiRustin removes only a copy that is still identical
//! to the bundled one, so a skill the user installed or edited is never lost.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use include_dir::{Dir, DirEntry, include_dir};
use serde::Serialize;

static SECURITY_AUDIT: Dir<'_> =
    include_dir!("$CARGO_MANIFEST_DIR/../../third_party/security-audit-skill/security-audit");
static SECURITY_AUDIT_LICENSE: &str =
    include_str!("../../../third_party/security-audit-skill/LICENSE");

/// A skill that TermiRustin can install.
#[derive(Debug, Clone, Serialize)]
pub struct Skill {
    /// The folder name the agent sees (from the skill's front matter).
    pub id: &'static str,
    pub name: &'static str,
    pub publisher: &'static str,
    pub license: &'static str,
    pub source: &'static str,
    /// The upstream commit the bundled copy comes from.
    pub commit: &'static str,
    pub summary: &'static str,
    /// What the skill needs on the machine where the agent runs.
    pub needs: &'static [&'static str],
    /// How to use it, as prompts for the agent.
    pub examples: &'static [&'static str],
    #[serde(skip)]
    pub license_text: &'static str,
    #[serde(skip)]
    files: &'static Dir<'static>,
}

pub fn catalog() -> Vec<Skill> {
    vec![Skill {
        id: "security-audit",
        name: "Security audit",
        publisher: "Cloudflare",
        license: "MIT",
        source: "https://github.com/cloudflare/security-audit-skill",
        commit: "ff8913ca900023b4b50b7d0db54fb9c321d7d29f",
        summary: "Turns a coding agent into a security auditor: answers security questions, reviews a \
                  change (diff, branch, pull request) and audits a whole codebase, with the attack \
                  path, impact, fix and an independent second check for each finding.",
        needs: &["node", "git"],
        examples: &[
            "security audit this codebase",
            "security review of this branch against main",
            "write a threat model file for this repository",
        ],
        license_text: SECURITY_AUDIT_LICENSE,
        files: &SECURITY_AUDIT,
    }]
}

pub fn find(id: &str) -> Result<Skill> {
    catalog()
        .into_iter()
        .find(|s| s.id == id)
        .with_context(|| format!("no bundled skill named {id:?}"))
}

/// A coding agent that loads skills from a directory.
#[derive(Debug, Clone, Serialize)]
pub struct Harness {
    pub id: &'static str,
    pub name: &'static str,
    /// The skills directory, relative to the home directory.
    pub dir: &'static str,
    /// Present when the agent has been set up for this user.
    detect: &'static str,
}

/// The agents and their skills directories, from the skill's install guide.
pub const HARNESSES: &[Harness] = &[
    Harness {
        id: "claude-code",
        name: "Claude Code",
        dir: ".claude/skills",
        detect: ".claude",
    },
    Harness {
        id: "codex",
        name: "Codex",
        dir: ".codex/skills",
        detect: ".codex",
    },
    Harness {
        id: "opencode",
        name: "OpenCode",
        dir: ".config/opencode/skills",
        detect: ".config/opencode",
    },
    Harness {
        id: "copilot",
        name: "GitHub Copilot",
        dir: ".copilot/skills",
        detect: ".copilot",
    },
    Harness {
        id: "antigravity",
        name: "Antigravity",
        dir: ".gemini/config/skills",
        detect: ".gemini",
    },
    Harness {
        id: "omp",
        name: "Pi / oh-my-pi",
        dir: ".omp/agent/skills",
        detect: ".omp",
    },
];

pub fn harness(id: &str) -> Result<&'static Harness> {
    HARNESSES.iter().find(|h| h.id == id).with_context(|| {
        let ids: Vec<_> = HARNESSES.iter().map(|h| h.id).collect();
        format!("unknown agent {id:?}; one of: {}", ids.join(", "))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    NotInstalled,
    /// The folder matches the bundled copy.
    Installed,
    /// A folder with that name exists but differs: another version, or edited.
    Different,
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub harness: &'static str,
    pub name: &'static str,
    pub path: PathBuf,
    /// The agent's configuration folder exists.
    pub detected: bool,
    pub state: State,
}

fn home() -> Result<PathBuf> {
    crate::paths::home_dir().context("cannot find the home directory")
}

pub fn status(skill: &Skill) -> Result<Vec<Status>> {
    status_in(&home()?, skill)
}

pub fn status_in(home: &Path, skill: &Skill) -> Result<Vec<Status>> {
    Ok(HARNESSES
        .iter()
        .map(|h| {
            let path = home.join(h.dir).join(skill.id);
            Status {
                harness: h.id,
                name: h.name,
                detected: home.join(h.detect).is_dir(),
                state: state_of(&path, skill.files),
                path,
            }
        })
        .collect())
}

fn state_of(path: &Path, files: &Dir) -> State {
    if !path.exists() {
        State::NotInstalled
    } else if same_files(path, files) {
        State::Installed
    } else {
        State::Different
    }
}

/// Every bundled file is present with the same content.
fn same_files(root: &Path, dir: &Dir) -> bool {
    dir.entries().iter().all(|e| match e {
        DirEntry::Dir(d) => same_files(root, d),
        DirEntry::File(f) => fs::read(root.join(f.path())).is_ok_and(|b| b == f.contents()),
    })
}

fn write_all(root: &Path, dir: &Dir) -> Result<()> {
    for e in dir.entries() {
        match e {
            DirEntry::Dir(d) => {
                fs::create_dir_all(root.join(d.path()))?;
                write_all(root, d)?;
            }
            DirEntry::File(f) => {
                let target = root.join(f.path());
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&target, f.contents())
                    .with_context(|| format!("writing {}", target.display()))?;
            }
        }
    }
    Ok(())
}

/// Install `skill` for the agent `harness`. A folder of the same name that
/// differs from the bundled copy is replaced only with `replace`.
pub fn install(skill: &Skill, harness: &str, replace: bool) -> Result<PathBuf> {
    install_in(&home()?, skill, harness, replace)
}

pub fn install_in(home: &Path, skill: &Skill, harness_id: &str, replace: bool) -> Result<PathBuf> {
    let h = harness(harness_id)?;
    let skills_dir = home.join(h.dir);
    let target = skills_dir.join(skill.id);
    match state_of(&target, skill.files) {
        State::Installed => return Ok(target),
        State::Different if !replace => bail!(
            "{} already has a different {} skill in {} (another version, or edited). \
             Replace it to install the bundled version.",
            h.name,
            skill.id,
            target.display()
        ),
        _ => {}
    }
    if target.is_symlink() {
        bail!("{} is a link; remove it first", target.display());
    }
    fs::create_dir_all(&skills_dir)
        .with_context(|| format!("creating {}", skills_dir.display()))?;
    // Write a complete copy next to the target, then swap it in, so the agent
    // never sees a half-written skill.
    let pid = std::process::id();
    let tmp = skills_dir.join(format!(".{}.termirustin-new-{pid}", skill.id));
    let old = skills_dir.join(format!(".{}.termirustin-old-{pid}", skill.id));
    let _ = fs::remove_dir_all(&tmp);
    if let Err(e) = write_all(&tmp, skill.files) {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    if target.exists() {
        fs::rename(&target, &old).with_context(|| format!("moving {}", target.display()))?;
    }
    if let Err(e) = fs::rename(&tmp, &target) {
        if old.exists() {
            let _ = fs::rename(&old, &target);
        }
        let _ = fs::remove_dir_all(&tmp);
        return Err(e).with_context(|| format!("installing into {}", target.display()));
    }
    if old.exists() {
        fs::remove_dir_all(&old).with_context(|| format!("removing {}", old.display()))?;
    }
    Ok(target)
}

/// Remove the skill from an agent, only when it is the unchanged bundled copy.
pub fn uninstall(skill: &Skill, harness: &str) -> Result<PathBuf> {
    uninstall_in(&home()?, skill, harness)
}

pub fn uninstall_in(home: &Path, skill: &Skill, harness_id: &str) -> Result<PathBuf> {
    let h = harness(harness_id)?;
    let target = home.join(h.dir).join(skill.id);
    match state_of(&target, skill.files) {
        State::NotInstalled => bail!("{} does not have the {} skill", h.name, skill.id),
        State::Different => bail!(
            "{} differs from the bundled copy (another version, or edited), so TermiRustin \
             leaves it alone. Remove the folder yourself if you no longer need it.",
            target.display()
        ),
        State::Installed => {}
    }
    if target.is_symlink() {
        bail!("{} is a link; remove it yourself", target.display());
    }
    fs::remove_dir_all(&target).with_context(|| format!("removing {}", target.display()))?;
    Ok(target)
}

/// The version of each tool the skills need, or `None` when it is missing.
pub fn tool_versions() -> Vec<(&'static str, Option<String>)> {
    ["node", "git"]
        .into_iter()
        .map(|tool| {
            let v = Command::new(tool)
                .arg("--version")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
            (tool, v)
        })
        .collect()
}

/// Number of files and bytes in the bundled copy.
pub fn size(skill: &Skill) -> (usize, u64) {
    fn walk(d: &Dir, acc: &mut (usize, u64)) {
        for e in d.entries() {
            match e {
                DirEntry::Dir(d) => walk(d, acc),
                DirEntry::File(f) => {
                    acc.0 += 1;
                    acc.1 += f.contents().len() as u64;
                }
            }
        }
    }
    let mut acc = (0, 0);
    walk(skill.files, &mut acc);
    acc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("trs-skills-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn bundled_skill_is_complete() {
        let s = find("security-audit").unwrap();
        let md = s
            .files
            .get_file("SKILL.md")
            .expect("SKILL.md")
            .contents_utf8()
            .unwrap();
        assert!(md.starts_with("---\nname: security-audit\n"));
        assert!(!md.contains('\r'), "LF line endings");
        assert!(s.files.get_file("unit-review/plan-units.cjs").is_some());
        assert!(s.license_text.contains("Cloudflare"));
        assert!(size(&s).0 > 50);
    }

    #[test]
    fn installs_checks_and_removes() {
        let home = temp_home("install");
        let s = find("security-audit").unwrap();
        fs::create_dir_all(home.join(".claude")).unwrap();
        let st = status_in(&home, &s).unwrap();
        let claude = st.iter().find(|x| x.harness == "claude-code").unwrap();
        assert!(claude.detected && claude.state == State::NotInstalled);
        assert!(!st.iter().find(|x| x.harness == "codex").unwrap().detected);

        let path = install_in(&home, &s, "claude-code", false).unwrap();
        assert_eq!(path, home.join(".claude/skills/security-audit"));
        assert!(path.join("SKILL.md").is_file());
        assert!(path.join("diff-review/review-schema.json").is_file());
        assert_eq!(state_of(&path, s.files), State::Installed);
        // Installing again is a no-op.
        install_in(&home, &s, "claude-code", false).unwrap();

        // An edited copy is neither overwritten nor removed without consent.
        fs::write(path.join("SKILL.md"), "edited").unwrap();
        assert_eq!(state_of(&path, s.files), State::Different);
        assert!(install_in(&home, &s, "claude-code", false).is_err());
        assert!(uninstall_in(&home, &s, "claude-code").is_err());
        assert_eq!(fs::read_to_string(path.join("SKILL.md")).unwrap(), "edited");
        install_in(&home, &s, "claude-code", true).unwrap();
        assert_eq!(state_of(&path, s.files), State::Installed);

        // Extra files of the user do not count as a change; no temp folders remain.
        uninstall_in(&home, &s, "claude-code").unwrap();
        assert!(!path.exists());
        let left: Vec<_> = fs::read_dir(home.join(".claude/skills")).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
        assert!(uninstall_in(&home, &s, "claude-code").is_err());
        assert!(install_in(&home, &s, "nope", false).is_err());
        fs::remove_dir_all(&home).unwrap();
    }
}
