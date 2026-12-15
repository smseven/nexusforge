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
            Some(Gate::Review) if !matches!(kind, RoleKind::Agent | RoleKind::Orchestrator) => {
                bail!("단계 '{}': review 게이트는 에이전트 역할이 맡아야 합니다", step.id)
            }
            _ => {}
        }
        if step.max_rounds.is_some() && step.gate != Some(Gate::Review) {
            bail!("단계 '{}': max_rounds 는 review 게이트에만 적을 수 있습니다", step.id);
        }
        if !step.design_previews.is_empty() && step.gate != Some(Gate::Approval) {
            bail!("단계 '{}': design_previews 는 approval 게이트에만 적을 수 있습니다", step.id);
        }
        for preview in &step.design_previews {
            let path = preview.path.replace('\\', "/");
            if preview.title.trim().is_empty()
                || path.starts_with('/')
                || path.contains(':')
                || path.split('/').any(|p| p.is_empty() || p == ".." || p == ".")
                || !path.to_ascii_lowercase().ends_with(".html")
            {
                bail!("단계 '{}': 시안에는 제목과 작업 폴더 안의 HTML 상대 경로가 필요합니다", step.id);
            }
        }
        // 승인과 완료 조건은 사람이 빼거나 조건으로 건너뛸 수 없다.
        if (step.optional || step.when.is_some()) && matches!(step.gate, Some(Gate::Approval | Gate::Exit)) {
            bail!("단계 '{}': 승인·완료 게이트는 optional 이나 when 으로 건너뛸 수 없습니다", step.id);
        }
        if let Some(when) = &step.when {
            if when.changed.iter().all(|p| p.trim().is_empty()) {
                bail!("단계 '{}': when.changed 에 경로 패턴을 하나 이상 적으세요", step.id);
            }
        }
        if step.parallel.is_some() {
            if matches!(step.gate, Some(Gate::Approval | Gate::Exit)) {
                bail!("단계 '{}': 승인·완료 게이트는 병렬로 묶을 수 없습니다", step.id);
            }
            if !sop.read_only(step) {
                bail!("단계 '{}': 병렬로 묶을 수 있는 것은 읽기 전용 단계(access: read 역할이나 review 게이트)뿐입니다", step.id);
            }
        }
        if let Some(target) = &step.rework {
            if !sop.steps.iter().take_while(|s| s.id != step.id).any(|s| &s.id == target) {
                bail!("단계 '{}' 의 rework '{}' 는 이 단계보다 앞에 있는 단계여야 합니다", step.id, target);
            }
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
    // 같은 병렬 묶음은 이웃해 있어야 한다. 떨어져 있으면 어느 시점에 함께 도는지 알 수 없다.
    let mut closed: HashSet<&str> = HashSet::new();
    let mut current: Option<&str> = None;
    for step in &sop.steps {
        let group = step.parallel.as_deref();
        if group != current {
            if let Some(prev) = current {
                closed.insert(prev);
            }
            if let Some(g) = group {
                if closed.contains(g) {
                    bail!("병렬 묶음 '{g}' 의 단계들은 서로 이웃해 있어야 합니다");
                }
            }
            current = group;
        }
    }
    for id in &sop.skip {
        match sop.steps.iter().find(|s| &s.id == id) {
            Some(step) if step.optional => {}
            Some(_) => bail!("단계 '{id}' 는 optional 이 아니어서 뺄 수 없습니다"),
            None => bail!("뺄 단계 '{id}' 가 SOP 에 없습니다"),
        }
    }
    Ok(())
}

/// 경로가 패턴에 맞는지. `*` 는 한 마디(`/` 사이) 안의 아무 글자, `**` 는 0개 이상의 마디다.
/// 패턴이 `/` 로 끝나면 그 폴더 아래 전부(`폴더/**`)로 본다.
pub fn path_matches(pattern: &str, path: &str) -> bool {
    let pattern = pattern.trim().trim_start_matches("./").replace('\\', "/");
    let pattern = if pattern.ends_with('/') { format!("{pattern}**") } else { pattern };
    let pat: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    fn segment(pat: &str, text: &str) -> bool {
        // `*` 만 다루는 한 마디 비교
        let (p, t): (Vec<char>, Vec<char>) = (pat.chars().collect(), text.chars().collect());
        let (mut pi, mut ti, mut star, mut mark) = (0, 0, None, 0);
        while ti < t.len() {
            if pi < p.len() && p[pi] != '*' && p[pi] == t[ti] {
                pi += 1;
                ti += 1;
            } else if pi < p.len() && p[pi] == '*' {
                star = Some(pi);
                mark = ti;
                pi += 1;
            } else if let Some(s) = star {
                pi = s + 1;
                mark += 1;
                ti = mark;
            } else {
                return false;
            }
        }
        p[pi..].iter().all(|c| *c == '*')
    }
    fn walk(pat: &[&str], parts: &[&str]) -> bool {
        match pat.first() {
            None => parts.is_empty(),
            Some(&"**") => (0..=parts.len()).any(|i| walk(&pat[1..], &parts[i..])),
            Some(p) => !parts.is_empty() && segment(p, parts[0]) && walk(&pat[1..], &parts[1..]),
        }
    }
    walk(&pat, &parts)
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

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"
id: t
name: T
description: d
roles:
  - { id: dev, name: Dev, title: 구현, kind: agent }
  - { id: rev, name: Rev, title: 리뷰, kind: agent, access: read }
  - { id: qa, name: QA, title: QA, kind: agent }
  - { id: human, name: H, title: 승인, kind: human }
  - { id: harness, name: Harness, title: 검증, kind: harness }
steps:
"#;

    fn sop(steps: &str) -> Result<Sop> {
        parse_sop(&format!("{BASE}{steps}"))
    }

    #[test]
    fn design_previews_are_optional_and_only_local_html_at_approval() {
        let old = sop("  - { id: a, role: human, title: 승인, gate: approval }\n").unwrap();
        assert!(!serde_json::to_value(&old.steps[0]).unwrap().as_object().unwrap().contains_key("design_previews"));
        let with_preview = sop("  - { id: a, role: human, title: 승인, gate: approval, design_previews: [{ title: 메인, path: docs/design/main.html }] }\n").unwrap();
        assert_eq!(with_preview.steps[0].design_previews[0].path, "docs/design/main.html");
        for path in ["../main.html", "/main.html", "C:/main.html", "https://example.com/main.html", "main.js"] {
            assert!(sop(&format!("  - {{ id: a, role: human, title: 승인, gate: approval, design_previews: [{{ title: 메인, path: '{path}' }}] }}\n")).is_err());
        }
        assert!(sop("  - { id: a, role: dev, title: 구현, design_previews: [{ title: 메인, path: main.html }] }\n").is_err());
        let old_event = serde_json::json!({"type": "approval.requested", "stepId": "a", "role": "human", "summary": "검토"});
        let event: crate::model::EventBody = serde_json::from_value(old_event.clone()).unwrap();
        assert_eq!(serde_json::to_value(event).unwrap(), old_event);
    }

    #[test]
    fn review_gates_read_roles_and_parallel_groups_parse() {
        let sop = sop(r#"
  - { id: build, role: dev, title: 구현 }
  - { id: r1, role: rev, title: 구조 리뷰, gate: review, parallel: gate, optional: true }
  - { id: r2, role: qa, title: QA 리뷰, gate: review, parallel: gate, max_rounds: 3, rework: build }
  - { id: exit, role: harness, title: 완료, gate: exit }
"#)
        .unwrap();
        assert!(sop.read_only(&sop.steps[1]), "access: read 역할");
        assert!(sop.read_only(&sop.steps[2]), "리뷰 게이트는 역할과 무관하게 읽기 전용");
        assert!(!sop.read_only(&sop.steps[0]));
        assert_eq!(sop.steps[2].review_rounds(), 3);
        assert_eq!(sop.steps[1].review_rounds(), crate::model::DEFAULT_REVIEW_ROUNDS);
    }

    #[test]
    fn rejects_unsafe_combinations() {
        let cases = [
            ("  - { id: a, role: human, title: 승인, gate: approval, optional: true }\n", "건너뛸 수 없습니다"),
            ("  - { id: e, role: harness, title: 완료, gate: exit, when: { changed: [\"src/\"] } }\n", "건너뛸 수 없습니다"),
            ("  - { id: b, role: dev, title: 구현, parallel: g }\n", "읽기 전용"),
            ("  - { id: r, role: harness, title: 리뷰, gate: review }\n", "에이전트 역할"),
            ("  - { id: b, role: dev, title: 구현, max_rounds: 2 }\n", "max_rounds"),
            ("  - { id: b, role: dev, title: 구현, when: { changed: [] } }\n", "when.changed"),
            ("  - { id: r, role: rev, title: 리뷰, gate: review, rework: later }\n  - { id: later, role: dev, title: 뒤 }\n", "앞에 있는"),
            (
                "  - { id: r1, role: rev, title: A, parallel: g }\n  - { id: b, role: dev, title: B }\n  - { id: r2, role: rev, title: C, parallel: g }\n",
                "이웃",
            ),
        ];
        for (steps, expected) in cases {
            let err = sop(steps).unwrap_err().to_string();
            assert!(err.contains(expected), "{steps}: {err}");
        }
    }

    #[test]
    fn only_optional_steps_can_be_skipped() {
        let mut sop = sop("  - { id: a, role: dev, title: A, optional: true }\n  - { id: b, role: dev, title: B }\n").unwrap();
        sop.skip = vec!["a".into()];
        assert!(validate(&sop).is_ok());
        sop.skip = vec!["b".into()];
        assert!(validate(&sop).unwrap_err().to_string().contains("optional"));
        sop.skip = vec!["zzz".into()];
        assert!(validate(&sop).is_err());
    }

    #[test]
    fn path_patterns() {
        assert!(path_matches("src/main/java/", "src/main/java/a/B.java"));
        assert!(path_matches("src/**/api/**", "src/main/java/x/api/Ctl.java"));
        assert!(path_matches("src/**/api/**", "src/api/Ctl.java"));
        assert!(!path_matches("src/**/api/**", "src/main/java/x/domain/A.java"));
        assert!(path_matches("openapi/*.json", "openapi/be.json"));
        assert!(!path_matches("openapi/*.json", "openapi/v1/be.json"));
        assert!(path_matches("**/*Controller.java", "a/b/UserController.java"));
        assert!(path_matches("*.md", "README.md"));
        assert!(!path_matches("*.md", "docs/a.md"));
    }

    #[test]
    fn project_sops_are_valid() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let sops = load_sops(&root).unwrap();
        assert!(sops.iter().any(|s| s.id == "backend-pipeline"));
    }
}
