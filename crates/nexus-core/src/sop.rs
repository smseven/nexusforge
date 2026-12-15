//! SOP 정의(YAML) 로더. `sops/*.yaml` 을 추가하면 코드 수정 없이 새 절차가 생긴다.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::model::{Gate, RoleKind, Sop};

/// 단계에 적을 수 있는 `max_iterations` 의 상한. 오타 하나로 구독 사용량을 다 쓰지 않게 한다.
const MAX_ITERATIONS_LIMIT: u32 = 60;

pub fn parse_sop(text: &str) -> Result<Sop> {
    let sop: Sop = serde_yaml_ng::from_str(text.trim_start_matches('\u{feff}'))?;
    validate(&sop)?;
    Ok(sop)
}

pub fn validate(sop: &Sop) -> Result<()> {
    let mut ids = HashSet::new();
    for role in &sop.roles {
        if !ids.insert(role.id.as_str()) {
            bail!("역할 id 중복: {}", role.id);
        }
    }
    let kind_of = |id: &str| sop.role(id).map(|r| r.kind);
    let mut step_ids = HashSet::new();
    for step in &sop.steps {
        if !step_ids.insert(step.id.as_str()) {
            bail!("단계 id 중복: {}", step.id);
        }
        let Some(kind) = kind_of(&step.role) else {
            bail!("단계 '{}' 의 역할 '{}' 이(가) roles 에 없습니다", step.id, step.role);
        };
        if let Some(v) = &step.verify {
            if kind_of(v) != Some(RoleKind::Harness) {
                bail!("단계 '{}' 의 verify '{}' 은(는) harness 역할이어야 합니다", step.id, v);
            }
        }
        match step.gate {
            Some(Gate::Approval) if kind != RoleKind::Human => {
                bail!("단계 '{}': approval 게이트는 human 역할만 맡을 수 있습니다", step.id)
            }
            Some(Gate::Exit) if kind != RoleKind::Harness => {
                bail!("단계 '{}': exit 게이트는 harness 역할만 맡을 수 있습니다", step.id)
            }
            _ => {}
        }
        if step.max_iterations.is_some_and(|n| !(1..=MAX_ITERATIONS_LIMIT).contains(&n)) {
            bail!("단계 '{}': max_iterations 는 1 에서 {MAX_ITERATIONS_LIMIT} 사이여야 합니다", step.id);
        }
        for h in &step.handoff {
            if kind_of(&h.to).is_none() {
                bail!("단계 '{}' 의 handoff 대상 '{}' 이(가) roles 에 없습니다", step.id, h.to);
            }
        }
    }
    if sop.steps.is_empty() {
        bail!("SOP '{}' 에 단계가 없습니다", sop.id);
    }
    Ok(())
}

/// `<root>/sops/*.yaml` 을 모두 읽는다. `*.sim.yaml` (시뮬레이션 대본)은 제외.
pub fn load_sops(root: &Path) -> Result<Vec<Sop>> {
    let dir = root.join("sops");
    let mut sops = Vec::new();
    for entry in std::fs::read_dir(&dir).with_context(|| format!("SOP 폴더를 열 수 없습니다: {}", dir.display()))? {
        let path = entry?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        if !name.ends_with(".yaml") || name.ends_with(".sim.yaml") {
            continue;
        }
        let text = std::fs::read_to_string(&path)?;
        let sop = parse_sop(&text).with_context(|| format!("SOP 파일 오류: {name}"))?;
        sops.push(sop);
    }
    sops.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(sops)
}
