//! 실행 설정 스냅샷. 실행을 시작할 때 고정한 엔진·모델·하네스·SOP·목표를 실행 기록 폴더의 `run.json` 에 남긴다.
//! 서버를 다시 시작한 뒤에도 이 파일로 같은 설정의 엔진을 다시 만들어 실행을 이어 간다.
//! `hash` 는 내용에서 계산한 값으로, 그 실행에 적용한 설정의 버전 식별자다.
//!
//! 엔진은 id 만 적는다. CLI 를 부르는 명령은 재개할 때 `engines.toml` 에서 다시 읽는다
//! (데이터 폴더의 파일에 적힌 문자열을 명령으로 실행하지 않는다).

use std::path::Path;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::HarnessConfig;
use crate::model::{Actor, Sop};

/// 실행 기록 폴더 안의 스냅샷 파일 이름
pub const FILE: &str = "run.json";

const VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunKind {
    /// SOP 실행
    Sop,
    /// 대화형 개발
    Chat,
}

/// 해시를 계산하는 대상: 실행의 동작을 정하는 설정 전부.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSettings {
    pub kind: RunKind,
    /// `engines.toml` 의 엔진 id. 시뮬레이션 에이전트면 None.
    pub engine: Option<String>,
    /// 엔진에서 고른 모델 id. CLI 의 기본 모델이면 None.
    pub model: Option<String>,
    /// 적용한 하네스의 이름: "project"(harness.toml) 또는 "generated"(하네스 생성기 결과)
    pub harness_name: String,
    /// 사용자가 고른 하네스 전문. 저장소를 연결한 실행에 더하는 `.git` 보호 규칙은 들어 있지 않고,
    /// 다시 만들 때 `repo::harden` 으로 더한다.
    pub harness: HarnessConfig,
    /// 실행에 쓴 SOP 전문. 대화형 개발은 대화형 SOP.
    pub sop: Sop,
    /// SOP 실행의 목표
    pub goal: Option<String>,
    /// 대화형 개발의 프로젝트 브리프
    pub brief: Option<String>,
    /// 실행을 시작할 때의 스킬 전부(본문과 참조 파일). 이어 갈 때 지금의 스킬 파일 대신 이것을 쓴다.
    /// 이 필드가 생기기 전에 남긴 스냅샷에는 없다(그 실행은 지금의 스킬 파일을 읽는다).
    /// 없을 때는 싣지 않는다: 예전 스냅샷의 해시가 그대로 맞아야 한다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<crate::skills::SkillRegistry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSnapshot {
    pub version: u32,
    /// 설정 내용의 해시(SHA-256 앞 12자리)
    pub hash: String,
    #[serde(flatten)]
    pub settings: RunSettings,
    /// 원격으로 시작한 계정. 누구의 실행인지의 근거다. 로컬에서 시작했으면 없고, 싣지 않는다.
    /// 실행의 동작을 정하는 설정이 아니므로 해시에 넣지 않는다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_by: Option<Actor>,
}

fn hash_of(settings: &RunSettings) -> Result<String> {
    let bytes = serde_json::to_vec(settings)?;
    Ok(hex::encode(Sha256::digest(bytes))[..12].to_string())
}

impl RunSnapshot {
    pub fn new(settings: RunSettings) -> Result<Self> {
        Ok(Self { version: VERSION, hash: hash_of(&settings)?, settings, requested_by: None })
    }

    /// 요청한 계정을 적는다. 해시는 그대로다.
    pub fn with_requester(self, actor: Option<Actor>) -> Self {
        Self { requested_by: actor, ..self }
    }

    /// 실행 기록 폴더에 남긴다. 쓰다 끊겨도 반쪽 파일이 남지 않게 임시 파일에 쓴 뒤 이름을 바꾼다.
    pub fn save(&self, run_dir: &Path) -> Result<()> {
        let temp = run_dir.join(format!("{FILE}.tmp"));
        std::fs::write(&temp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&temp, run_dir.join(FILE))?;
        Ok(())
    }

    /// 실행 기록 폴더에서 읽는다. 파일이 없거나(스냅샷을 남기기 전에 만든 실행), 형식 버전이 다르거나,
    /// 내용이 해시와 맞지 않으면 오류다.
    pub fn load(run_dir: &Path) -> Result<Self> {
        let path = run_dir.join(FILE);
        if !path.is_file() {
            bail!("실행 설정 스냅샷이 없습니다(스냅샷을 남기기 전에 만든 실행입니다)");
        }
        let text = std::fs::read_to_string(&path)?;
        let snapshot: Self = serde_json::from_str(&text).context("실행 설정 스냅샷을 읽을 수 없습니다")?;
        if snapshot.version != VERSION {
            bail!("실행 설정 스냅샷의 형식 버전({})을 지원하지 않습니다", snapshot.version);
        }
        if hash_of(&snapshot.settings)? != snapshot.hash {
            bail!("실행 설정 스냅샷의 내용이 기록한 해시와 다릅니다");
        }
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> RunSettings {
        let sop: Sop = serde_json::from_value(serde_json::json!({
            "id": "s", "name": "S", "description": "d",
            "roles": [{ "id": "dev", "name": "Dev", "title": "개발", "kind": "agent" }],
            "steps": [{ "id": "build", "role": "dev", "title": "구현" }],
        }))
        .unwrap();
        let harness = HarnessConfig::parse(
            "[sandbox]\nruntime = \"docker\"\nallowed_commands = [\"node\"]\n[hooks.post_edit]\njavascript = [\"node --check {file}\"]\n[exit_criteria]\nmin_test_coverage = 80.0\n",
        )
        .unwrap();
        RunSettings {
            kind: RunKind::Sop,
            engine: Some("claude".into()),
            model: None,
            harness_name: "generated".into(),
            harness,
            sop,
            goal: Some("슬러그 기능".into()),
            brief: None,
            skills: None,
        }
    }

    #[test]
    fn snapshots_written_before_the_new_fields_still_load() {
        // 스킬 고정, 역할 권한, 리뷰 게이트 같은 필드가 생기기 전의 스냅샷: 기본값인 필드는 싣지 않으므로 해시가 그대로 맞는다.
        let dir = temp("legacy");
        let old = settings();
        let value = serde_json::to_value(&old).unwrap();
        assert!(value.get("skills").is_none());
        let sop = value["sop"].to_string();
        for absent in ["\"access\"", "\"optional\"", "\"when\"", "\"parallel\"", "\"max_rounds\"", "\"skip\""] {
            assert!(!sop.contains(absent), "{absent} 가 실리면 예전 스냅샷의 해시가 달라진다");
        }
        RunSnapshot::new(old).unwrap().save(&dir).unwrap();
        assert!(RunSnapshot::load(&dir).is_ok());
    }

    #[test]
    fn pinned_skills_change_the_hash_and_survive_a_reload() {
        let dir = temp("skills");
        let root = std::env::temp_dir().join(format!("nexus-snap-skills-{}", std::process::id()));
        let folder = root.join("skills").join("demo");
        std::fs::create_dir_all(folder.join("references")).unwrap();
        std::fs::write(folder.join("SKILL.md"), "---\nname: demo\ndescription: d\n---\n처음 본문").unwrap();
        std::fs::write(folder.join("references").join("rules.md"), "규칙 v1").unwrap();
        let mut pinned = settings();
        pinned.skills = Some(crate::skills::SkillRegistry::load(&root).unwrap());
        let saved = RunSnapshot::new(pinned).unwrap();
        assert_ne!(saved.hash, RunSnapshot::new(settings()).unwrap().hash);
        saved.save(&dir).unwrap();
        // 시작한 뒤 스킬 파일을 고쳐도 스냅샷의 스킬은 그대로다.
        std::fs::write(folder.join("SKILL.md"), "---\nname: demo\ndescription: d\n---\n바뀐 본문").unwrap();
        let loaded = RunSnapshot::load(&dir).unwrap();
        let skills = loaded.settings.skills.unwrap();
        assert_eq!(skills.get("demo").unwrap().body, "처음 본문");
        assert_eq!(skills.get("demo").unwrap().reference("rules.md").unwrap().text, "규칙 v1");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("nexusforge-snapshot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn saved_snapshot_loads_with_the_same_settings_and_hash() {
        let dir = temp("roundtrip");
        let saved = RunSnapshot::new(settings()).unwrap();
        saved.save(&dir).unwrap();
        let loaded = RunSnapshot::load(&dir).unwrap();
        assert_eq!(loaded.hash, saved.hash);
        assert_eq!(loaded.hash.len(), 12);
        assert_eq!(loaded.settings.engine.as_deref(), Some("claude"));
        assert_eq!(loaded.settings.harness.sandbox.allowed_commands, ["node"]);
        assert_eq!(loaded.settings.harness.exit_criteria.min_test_coverage, Some(80.0));
        assert_eq!(loaded.settings.harness.hooks.post_edit["javascript"], ["node --check {file}"]);
        assert_eq!(loaded.settings.sop.steps[0].id, "build");
        assert!(!dir.join("run.json.tmp").exists());
    }

    #[test]
    fn requester_does_not_change_the_hash_and_survives_a_reload() {
        let dir = temp("requester");
        let local = RunSnapshot::new(settings()).unwrap();
        assert!(local.requested_by.is_none());
        assert!(serde_json::to_value(&local).unwrap().get("requestedBy").is_none(), "로컬 실행에는 싣지 않는다");
        let actor = Actor { account_id: "acc-1".into(), name: "홍길동".into() };
        let remote = RunSnapshot::new(settings()).unwrap().with_requester(Some(actor.clone()));
        assert_eq!(remote.hash, local.hash);
        remote.save(&dir).unwrap();
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["requestedBy"]["accountId"], "acc-1");
        let loaded = RunSnapshot::load(&dir).unwrap();
        assert_eq!(loaded.hash, local.hash);
        assert_eq!(loaded.requested_by, Some(actor));
        assert!(serde_json::to_value(&loaded.settings).unwrap().get("requestedBy").is_none(), "설정(해시 대상)에 섞이지 않는다");
    }

    #[test]
    fn hash_changes_with_the_settings() {
        let base = RunSnapshot::new(settings()).unwrap();
        let mut other = settings();
        other.harness.guardrails.blocked_commands.push("rm -rf".into());
        assert_ne!(RunSnapshot::new(other).unwrap().hash, base.hash);
        let mut other = settings();
        other.goal = Some("다른 목표".into());
        assert_ne!(RunSnapshot::new(other).unwrap().hash, base.hash);
        assert_eq!(RunSnapshot::new(settings()).unwrap().hash, base.hash);
    }

    #[test]
    fn missing_edited_or_unknown_version_snapshots_are_rejected() {
        let dir = temp("reject");
        assert!(RunSnapshot::load(&dir).is_err(), "파일이 없으면 오류");

        RunSnapshot::new(settings()).unwrap().save(&dir).unwrap();
        let path = dir.join(FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        // 해시는 그대로 두고 허용 명령만 바꾼 파일은 받지 않는다.
        std::fs::write(&path, text.replace("\"node\"", "\"bash\"")).unwrap();
        assert!(RunSnapshot::load(&dir).unwrap_err().to_string().contains("해시"));

        std::fs::write(&path, text.replace("\"version\": 1", "\"version\": 99")).unwrap();
        assert!(RunSnapshot::load(&dir).unwrap_err().to_string().contains("버전"));

        std::fs::write(&path, "{").unwrap();
        assert!(RunSnapshot::load(&dir).is_err());
    }
}
