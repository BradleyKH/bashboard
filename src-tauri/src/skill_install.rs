//! The Claude Code skill that teaches `bb` (docs/design/app.md section 3.13), installed by
//! `bb skill install` and the Help tab's Setup list (4.18). `bb` includes this file by path, so it
//! uses only `std`; the app's commands live in `hook_install.rs`.

use std::io;
use std::path::{Path, PathBuf};

/// The skill text, compiled into both `bb` and the app.
pub const SKILL: &str = include_str!("../skills/bashboard/SKILL.md");

/// The installed file against [`SKILL`]. `Foreign` is a file by that name without the
/// `bashboard-skill: true` marker: the user's own, which install never replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillState {
    Missing,
    Current,
    Outdated,
    Foreign,
}

/// `<claude home>/skills/bashboard/SKILL.md`, where `claude_home` is the `.claude` folder.
pub fn skill_path(claude_home: &Path) -> PathBuf {
    claude_home.join("skills").join("bashboard").join("SKILL.md")
}

pub fn skill_state(claude_home: &Path) -> Result<SkillState, String> {
    let path = skill_path(claude_home);
    match std::fs::read_to_string(&path) {
        Ok(existing) if existing == SKILL => Ok(SkillState::Current),
        Ok(existing) if is_bashboard_skill(&existing) => Ok(SkillState::Outdated),
        Ok(_) => Ok(SkillState::Foreign),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(SkillState::Missing),
        Err(e) => Err(format!("could not read {}: {e}", path.display())),
    }
}

/// Writes the skill unless it is current, and refuses to replace a foreign file. Returns the
/// line `bb skill install` prints.
pub fn install_skill(claude_home: &Path) -> Result<String, String> {
    let path = skill_path(claude_home);
    let shown = path.display();
    match skill_state(claude_home)? {
        SkillState::Current => return Ok(format!("The Bashboard skill at {shown} is already up to date.")),
        // Someone else's skill by the same name is theirs to move, not ours to replace.
        SkillState::Foreign => {
            return Err(format!(
                "{shown} exists and is not Bashboard's (its front matter lacks \
                 \"bashboard-skill: true\"); move it aside to install"
            ));
        }
        SkillState::Missing | SkillState::Outdated => {}
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    }
    std::fs::write(&path, SKILL).map_err(|e| format!("could not write {shown}: {e}"))?;
    Ok(format!("Installed the Bashboard skill at {shown}."))
}

/// Whether a skill file's front matter carries the `bashboard-skill: true` marker.
pub fn is_bashboard_skill(text: &str) -> bool {
    let mut lines = text.trim_start_matches('\u{feff}').lines().map(str::trim);
    if lines.next() != Some("---") {
        return false;
    }
    lines
        .take_while(|l| *l != "---")
        .any(|l| l == "bashboard-skill: true")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_marker() {
        assert!(is_bashboard_skill(SKILL));
        assert!(is_bashboard_skill("---\r\nname: x\r\nbashboard-skill: true\r\n---\r\nbody"));
        assert!(!is_bashboard_skill("---\nname: x\n---\nbashboard-skill: true\n"));
        assert!(!is_bashboard_skill("name: x\nbashboard-skill: true\n"));
        assert!(!is_bashboard_skill("---\nbashboard-skill: false\n---\n"));
    }

    #[test]
    fn skill_names_every_command() {
        let reference: serde_json::Value =
            serde_json::from_str(include_str!("../cli-commands.json")).unwrap();
        let commands = reference["commands"].as_array().unwrap();
        assert!(!commands.is_empty());
        let missing: Vec<&str> = commands
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .filter(|name| !SKILL.contains(&format!("bb {name}")))
            .collect();
        assert!(missing.is_empty(), "SKILL.md never mentions: {missing:?}");
    }

    #[test]
    fn install_writes_updates_and_refuses_foreign_files() {
        let home = std::env::temp_dir().join(format!("bb-skill-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let claude = home.join(".claude");
        let path = skill_path(&claude);
        assert_eq!(skill_state(&claude).unwrap(), SkillState::Missing);
        assert!(install_skill(&claude).unwrap().starts_with("Installed"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SKILL);
        assert_eq!(skill_state(&claude).unwrap(), SkillState::Current);
        assert!(install_skill(&claude).unwrap().contains("already up to date"));
        // An older copy of ours is replaced.
        std::fs::write(&path, "---\nbashboard-skill: true\n---\nold").unwrap();
        assert_eq!(skill_state(&claude).unwrap(), SkillState::Outdated);
        assert!(install_skill(&claude).unwrap().starts_with("Installed"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SKILL);
        // Someone else's is left alone.
        std::fs::write(&path, "---\nname: bashboard\n---\nmine").unwrap();
        assert_eq!(skill_state(&claude).unwrap(), SkillState::Foreign);
        assert!(install_skill(&claude).unwrap_err().contains("bashboard-skill: true"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "---\nname: bashboard\n---\nmine");
        let _ = std::fs::remove_dir_all(&home);
    }
}
