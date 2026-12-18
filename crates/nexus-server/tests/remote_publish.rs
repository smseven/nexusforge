//! 원격 올리기 페이지(`/publish/{id}`): 실행을 시작한 팀원이 변경을 확인하고, 하네스가 그 팀원을 작성자로 커밋한 뒤
//! 결과 브랜치(`nexus/<실행 id>`)만 프로젝트의 `push_remote` 로 올린다. 쿠키 세션과 CSRF 토큰만 받는다.

mod common;

use common::*;

/// git 을 실행하고 표준 출력을 돌려준다. 실패하면 시험이 실패한다.
fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().expect("git 이 설치돼 있어야 한다");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// 저장소의 참조 이름(정렬)
fn refs(dir: &Path) -> Vec<String> {
    let mut refs: Vec<String> = git_out(dir, &["for-each-ref", "--format=%(refname)"]).lines().map(String::from).collect();
    refs.sort();
    refs
}

fn slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// 시험 하나의 저장소들: 커밋 하나가 있는 원본과, 그 `main` 을 올려 둔 빈(bare) 저장소 `origin`.
struct Repos {
    source: PathBuf,
    origin: PathBuf,
}

fn repos(name: &str) -> Repos {
    let base = std::env::temp_dir().join(format!("nexus-remote-publish-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (source, origin) = (base.join("source"), base.join("origin.git"));
    make_repo(&source);
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare"]);
    git(&source, &["remote", "add", "origin", &slash(&origin)]);
    git(&source, &["push", "-q", "--no-verify", "origin", "main"]);
    Repos { source, origin }
}

/// 프로젝트 `shop`(원본 저장소, `push_remote` 는 `push` 일 때만)을 둔 서버. 루트 하네스는 호스트 실행이고
/// (Docker 없이 도는 시험), 그래서 `allow_host_runtime = true` 를 둔다.
fn publish_app(name: &str, push: bool) -> (RemoteApp, Repos) {
    let repos = repos(name);
    let remote = if push { "push_remote = \"origin\"\n" } else { "" };
    let toml = format!("{}allow_host_runtime = true\n\n[[project]]\nid = \"shop\"\nname = \"가게\"\nrepo_path = \"{}\"\n{remote}", remote_toml(), slash(&repos.source));
    let app = app_with(&format!("publish-{name}"), Some(&toml));
    std::fs::write(app.root.join("harness.toml"), "[sandbox]\nruntime = 'host'\nallowed_commands = ['node']\n").unwrap();
    (app, repos)
}

fn publish_path(id: &str) -> String {
    format!("/publish/{id}")
}

fn shop_args(goal: &str) -> serde_json::Value {
    let mut args = sop_args(goal);
    args["project"] = serde_json::json!("shop");
    args
}

fn workspace(app: &RemoteApp, id: &str) -> PathBuf {
    app.data.join("runs").join(id).join("workspace")
}

/// 프로젝트 `shop` 에서 시뮬레이션 SOP 를 시작해 승인 대기에서 멈춘 실행. 작업 폴더에 파일 하나를 더 쓴다.
async fn stopped_run(app: &RemoteApp, token: &str) -> String {
    let id = waiting_run(app, token, shop_args("올리기 시험")).await;
    let (text, error) = tool_text(&mcp_call(app, token, "stop_run", serde_json::json!({ "run_id": id })).await);
    assert!(!error, "{text}");
    until_status(app, token, &id, "stopped").await;
    std::fs::write(workspace(app, &id).join("feature.mjs"), "export const feature = 1;\n").unwrap();
    id
}

async fn open_publish(browser: &mut Browser, app: &RemoteApp, id: &str) -> Reply {
    let page = browser.get(&app.public(), &publish_path(id)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    page
}

fn events_of(app: &RemoteApp, id: &str, kind: &str) -> Vec<serde_json::Value> {
    audit_of(app, id).into_iter().filter(|e| e["type"] == kind).collect()
}

fn account_audit(app: &RemoteApp) -> Vec<serde_json::Value> {
    let text = std::fs::read_to_string(app.data.join("remote").join("audit.jsonl")).unwrap_or_default();
    text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

/// 결과 브랜치가 원본에도 origin 에도 생기지 않았는지
fn assert_nothing_published(repos: &Repos, id: &str) {
    let branch = format!("refs/heads/nexus/{id}");
    assert!(!refs(&repos.source).contains(&branch), "{:?}", refs(&repos.source));
    assert_eq!(refs(&repos.origin), ["refs/heads/main"]);
}

#[tokio::test]
async fn publish_commits_as_the_member_and_pushes_the_result_branch() {
    let (app, repos) = publish_app("main", true);
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let public = app.public();
    let head = git_out(&repos.source, &["rev-parse", "HEAD"]);

    // 에이전트가 일하는 중(승인 대기도 진행 중이다)에는 버튼이 없고, 보내도 409 다.
    let id = waiting_run(&app, &kim, shop_args("올리기 시험")).await;
    let page = open_publish(&mut browser, &app, &id).await;
    assert!(page.body.contains("일하는 중") && !page.body.contains("커밋하고 올리기</button>"), "{}", page.body);
    let account = browser.get(&public, "/account").await;
    let busy = browser.submit(&public, &publish_path(&id), &account.body, &[("tree", "0"), ("message", "지금")]).await;
    assert_eq!(busy.status, StatusCode::CONFLICT, "{}", busy.body);
    let busy = browser.submit(&public, &format!("{}/push", publish_path(&id)), &account.body, &[]).await;
    assert_eq!(busy.status, StatusCode::CONFLICT, "{}", busy.body);
    let (text, error) = tool_text(&mcp_call(&app, &kim, "stop_run", serde_json::json!({ "run_id": id })).await);
    assert!(!error, "{text}");
    until_status(&app, &kim, &id, "stopped").await;
    std::fs::write(workspace(&app, &id).join("feature.mjs"), "export const feature = 1;\n").unwrap();

    // 페이지는 시뮬레이션 표시, 바뀐 파일과 diff, 커밋 메시지 칸과 버튼을 보여 준다. 이 PC 의 경로는 없다.
    let page = open_publish(&mut browser, &app, &id).await;
    for needle in ["시뮬레이션 에이전트", "feature.mjs", "+export const feature = 1;", r#"name="message""#, r#"name="tree""#, "커밋하고 올리기"] {
        assert!(page.body.contains(needle), "{needle}: {}", page.body);
    }
    assert_no_local_paths(&app, &page.body);
    for path in [&repos.source, &repos.origin] {
        assert!(!page.body.contains(&slash(path)) && !page.body.contains(&*path.to_string_lossy()), "{}", page.body);
    }

    let done = browser.submit(&public, &publish_path(&id), &page.body, &[("message", "기능 추가")]).await;
    assert_eq!(done.location(), publish_path(&id));
    // origin 에는 원래 있던 main 과 결과 브랜치 하나만 생겼고, 작성자는 팀원, 커밋한 사람은 저장소 설정이다.
    let branch = format!("nexus/{id}");
    assert_eq!(refs(&repos.origin), ["refs/heads/main".to_string(), format!("refs/heads/{branch}")]);
    assert_eq!(git_out(&repos.origin, &["log", "-1", "--format=%an <%ae>", &branch]), "이름-kim <kim@example.com>");
    assert_eq!(git_out(&repos.origin, &["log", "-1", "--format=%cn <%ce>|%s", &branch]), "Tester <t@example.com>|기능 추가");
    assert_eq!(git_out(&repos.origin, &["rev-parse", "main"]), head);
    // 원본의 현재 브랜치와 HEAD 는 그대로다.
    assert_eq!(git_out(&repos.source, &["symbolic-ref", "--short", "HEAD"]), "main");
    assert_eq!(git_out(&repos.source, &["rev-parse", "HEAD"]), head);

    let committed = events_of(&app, &id, "repo.committed");
    assert_eq!(committed.len(), 1, "{committed:?}");
    assert_eq!(committed[0]["by"]["accountId"], "kim", "{:?}", committed[0]);
    let pushed = events_of(&app, &id, "repo.pushed");
    assert_eq!(pushed.len(), 1, "{pushed:?}");
    assert_eq!((pushed[0]["remote"].as_str(), pushed[0]["branch"].as_str()), (Some("origin"), Some(branch.as_str())));
    assert_eq!(pushed[0]["commit"].as_str(), Some(git_out(&repos.origin, &["rev-parse", &branch]).as_str()));
    assert_eq!(pushed[0]["by"]["accountId"], "kim", "{:?}", pushed[0]);

    // 올린 뒤 페이지와 get_changes 는 브랜치 이름을 준다(로컬 경로 remote 라 비교 주소는 없다).
    let page = open_publish(&mut browser, &app, &id).await;
    assert!(page.body.contains("올렸습니다") && page.body.contains(&branch), "{}", page.body);
    assert_no_local_paths(&app, &page.body);
    let (text, error) = tool_text(&mcp_call(&app, &kim, "get_changes", serde_json::json!({ "run_id": id })).await);
    assert!(!error, "{text}");
    assert_eq!(field(&text, "pushed_branch"), Some(branch.clone()), "{text}");
    assert_eq!(field(&text, "compare_url"), None, "{text}");

    // 추가 작업 뒤에 다시 올리면 같은 브랜치에 커밋이 쌓인다.
    std::fs::write(workspace(&app, &id).join("more.mjs"), "export const more = 2;\n").unwrap();
    let page = open_publish(&mut browser, &app, &id).await;
    let done = browser.submit(&public, &publish_path(&id), &page.body, &[("message", "더 추가")]).await;
    assert_eq!(done.location(), publish_path(&id));
    assert_eq!(git_out(&repos.origin, &["log", "--format=%s", &branch]).lines().take(2).collect::<Vec<_>>(), ["더 추가", "기능 추가"]);
    assert_eq!(refs(&repos.origin).len(), 2);
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn stale_tree_is_refused() {
    let (app, repos) = publish_app("stale", true);
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = stopped_run(&app, &kim).await;
    let page = open_publish(&mut browser, &app, &id).await;
    // 페이지를 연 뒤에 작업 폴더가 바뀌면 본 내용과 다르므로 커밋하지 않는다.
    std::fs::write(workspace(&app, &id).join("late.mjs"), "export const late = 1;\n").unwrap();
    let done = browser.submit(&app.public(), &publish_path(&id), &page.body, &[("message", "늦은 변경")]).await;
    assert_eq!(done.status, StatusCode::CONFLICT, "{}", done.body);
    assert!(done.body.contains("다시 확인"), "{}", done.body);
    assert_no_local_paths(&app, &done.body);
    assert_nothing_published(&repos, &id);
    assert!(events_of(&app, &id, "repo.committed").is_empty());
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn secret_warning_needs_the_checkbox() {
    let (app, repos) = publish_app("secret", true);
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = stopped_run(&app, &kim).await;
    let config = workspace(&app, &id).join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("local.js"), "export const region = 'kr';\n\nexport const apiKey = \"abcdefgh12345678\";\n").unwrap();

    // 경고는 자리(파일:줄)만 보여 주고, 확인 표시 칸이 있다.
    let page = open_publish(&mut browser, &app, &id).await;
    assert!(page.body.contains("config/local.js:3"), "{}", page.body);
    assert!(page.body.contains(r#"name="secrets_reviewed""#), "{}", page.body);
    let public = app.public();
    let refused = browser.submit(&public, &publish_path(&id), &page.body, &[("message", "설정 추가")]).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert!(refused.body.contains("시크릿"), "{}", refused.body);
    assert!(!refused.body.contains("변경 탭") && refused.body.contains("올리기 페이지"), "팀원에게는 Studio 의 변경 탭이 없다: {}", refused.body);
    assert_nothing_published(&repos, &id);

    let done = browser.submit(&public, &publish_path(&id), &page.body, &[("message", "설정 추가"), ("secrets_reviewed", "true")]).await;
    assert_eq!(done.location(), publish_path(&id));
    let committed = events_of(&app, &id, "repo.committed");
    assert_eq!(committed[0]["secrets"], 1, "{:?}", committed[0]);
    assert!(refs(&repos.origin).contains(&format!("refs/heads/nexus/{id}")));
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn owner_commits_not_on_the_remote_block_publishing() {
    let (app, repos) = publish_app("ahead", true);
    // 소유자가 아직 올리지 않은 커밋 위에서 실행이 시작된다.
    git(&repos.source, &["commit", "-q", "--allow-empty", "-m", "owner private plan"]);
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = stopped_run(&app, &kim).await;
    let public = app.public();

    // 페이지는 수만 알리고(커밋 제목은 보이지 않는다) 버튼을 두지 않는다.
    let page = open_publish(&mut browser, &app, &id).await;
    assert!(page.body.contains("아직 없는 커밋이 1개"), "{}", page.body);
    assert!(!page.body.contains("owner private plan"), "{}", page.body);
    assert!(!page.body.contains("커밋하고 올리기</button>") && !page.body.contains("다시 올리기</button>"), "{}", page.body);

    // 폼을 직접 보내도 커밋하거나 올리지 않는다.
    let account = browser.get(&public, "/account").await;
    let tree = git_out(&workspace(&app, &id), &["write-tree"]);
    let done = browser.submit(&public, &publish_path(&id), &account.body, &[("tree", &tree), ("message", "올려 줘")]).await;
    assert_eq!(done.status, StatusCode::CONFLICT, "{}", done.body);
    assert!(done.body.contains("1개") && !done.body.contains("owner private plan"), "{}", done.body);
    let again = browser.submit(&public, &format!("{}/push", publish_path(&id)), &account.body, &[]).await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.body);
    assert_nothing_published(&repos, &id);
    assert!(events_of(&app, &id, "repo.committed").is_empty());
    app.built.control.shutdown().await;
}

/// 소유자가 결과 브랜치에 손으로 얹은 커밋(하네스가 이 실행에서 커밋하지 않은 것)이 있으면, 같은 작성자로 적혀 있어도
/// 페이지는 수만 알리고 버튼을 두지 않으며, 두 POST 도 커밋·push 하기 전에 거절한다.
#[tokio::test]
async fn commits_the_harness_did_not_make_block_publishing() {
    let (app, repos) = publish_app("foreign", true);
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = stopped_run(&app, &kim).await;
    let public = app.public();
    let branch = format!("nexus/{id}");
    let page = open_publish(&mut browser, &app, &id).await;
    let done = browser.submit(&public, &publish_path(&id), &page.body, &[("message", "기능 추가")]).await;
    assert_eq!(done.location(), publish_path(&id));
    let own = git_out(&repos.source, &["rev-parse", &branch]);

    // 소유자가 결과 브랜치 위에 팀원과 같은 작성자로 커밋을 얹는다.
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(&repos.source)
        .args(["commit-tree", &format!("{own}^{{tree}}"), "-p", &own, "-m", "owner private plan"])
        .env("GIT_AUTHOR_NAME", "이름-kim")
        .env("GIT_AUTHOR_EMAIL", "kim@example.com")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let foreign = String::from_utf8_lossy(&out.stdout).trim().to_string();
    git(&repos.source, &["update-ref", &format!("refs/heads/{branch}"), &foreign]);
    std::fs::write(workspace(&app, &id).join("more.mjs"), "export const more = 2;\n").unwrap();

    let page = open_publish(&mut browser, &app, &id).await;
    assert!(page.body.contains("하네스가 이 실행에서 커밋하지 않은 것이 1개"), "{}", page.body);
    assert!(!page.body.contains("owner private plan") && !page.body.contains(&foreign), "{}", page.body);
    assert!(!page.body.contains("커밋하고 올리기</button>") && !page.body.contains("다시 올리기</button>"), "{}", page.body);
    assert_no_local_paths(&app, &page.body);

    let account = browser.get(&public, "/account").await;
    let tree = git_out(&workspace(&app, &id), &["write-tree"]);
    let refused = browser.submit(&public, &publish_path(&id), &account.body, &[("tree", &tree), ("message", "올려 줘")]).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert!(refused.body.contains("1개") && !refused.body.contains("owner private plan"), "{}", refused.body);
    let again = browser.submit(&public, &format!("{}/push", publish_path(&id)), &account.body, &[]).await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{}", again.body);
    assert_eq!(git_out(&repos.origin, &["rev-parse", &branch]), own, "origin 의 결과 브랜치가 바뀌면 안 된다");
    assert_eq!(events_of(&app, &id, "repo.committed").len(), 1);
    assert_eq!(events_of(&app, &id, "repo.pushed").len(), 1);

    // 소유자가 결과 브랜치를 이 실행의 커밋으로 되돌리면 다시 커밋하고 올릴 수 있다.
    git(&repos.source, &["update-ref", &format!("refs/heads/{branch}"), &own]);
    let page = open_publish(&mut browser, &app, &id).await;
    let done = browser.submit(&public, &publish_path(&id), &page.body, &[("message", "더 추가")]).await;
    assert_eq!(done.location(), publish_path(&id));
    assert_eq!(git_out(&repos.origin, &["log", "--format=%s", &branch]).lines().take(2).collect::<Vec<_>>(), ["더 추가", "기능 추가"]);
    app.built.control.shutdown().await;
}

/// 팀원이 올리기 페이지를 연 뒤에 소유자가 실행의 작업 폴더에서 직접 커밋하면, 그 페이지로 보낸 커밋은 거절되고
/// 소유자의 커밋은 하네스의 커밋으로 기록되지도 올라가지도 않는다. 소유자가 안내대로 고정한 관리 폴더에서 HEAD 를
/// 되돌리면 같은 페이지로 다시 커밋하고 올릴 수 있다.
#[tokio::test]
async fn a_commit_made_in_the_workspace_after_the_page_opened_is_not_published() {
    let (app, repos) = publish_app("owner-head", true);
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = stopped_run(&app, &kim).await;
    let public = app.public();
    let page = open_publish(&mut browser, &app, &id).await;

    // 소유자가 작업 폴더에서 팀원이 본 그 내용을 직접 커밋한다(트리가 같아 페이지의 확인 값은 그대로 맞는다).
    let ws = workspace(&app, &id);
    let base = git_out(&ws, &["rev-parse", "HEAD"]);
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "owner private plan"]);
    let owner = git_out(&ws, &["rev-parse", "HEAD"]);

    let refused = browser.submit(&public, &publish_path(&id), &page.body, &[("message", "기능 추가")]).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert!(refused.body.contains("하네스가 이 실행에서 만들지 않은 커밋이 1개"), "{}", refused.body);
    assert!(!refused.body.contains("owner private plan") && !refused.body.contains("git reset"), "{}", refused.body);
    assert_no_local_paths(&app, &refused.body);
    assert_nothing_published(&repos, &id);
    assert!(events_of(&app, &id, "repo.committed").is_empty());
    let account = browser.get(&public, "/account").await;
    let push = browser.submit(&public, &format!("{}/push", publish_path(&id)), &account.body, &[]).await;
    assert_eq!(push.status, StatusCode::CONFLICT, "{}", push.body);
    assert_nothing_published(&repos, &id);

    // 소유자가 안내대로 작업 폴더의 .git 을 거치지 않고 HEAD 를 되돌린다.
    let admin = std::fs::read_to_string(app.data.join("runs").join(&id).join(nexus_core::repo::ADMIN_FILE)).unwrap();
    let out = std::process::Command::new("git")
        .arg(format!("--git-dir={}", admin.trim()))
        .args(["update-ref", "HEAD", &base, &owner])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let done = browser.submit(&public, &publish_path(&id), &page.body, &[("message", "기능 추가")]).await;
    assert_eq!(done.location(), publish_path(&id));
    let branch = format!("nexus/{id}");
    assert_eq!(git_out(&repos.origin, &["log", "--format=%s", &branch]).lines().collect::<Vec<_>>(), ["기능 추가", "init"]);
    assert_eq!(git_out(&repos.origin, &["log", "-1", "--format=%an <%ae>", &branch]), "이름-kim <kim@example.com>");
    let committed = events_of(&app, &id, "repo.committed");
    assert_eq!(committed.len(), 1, "{committed:?}");
    assert_ne!(committed[0]["commit"].as_str(), Some(owner.as_str()));
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn project_without_push_remote_cannot_publish() {
    let (app, repos) = publish_app("no-remote", false);
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = stopped_run(&app, &kim).await;
    let page = open_publish(&mut browser, &app, &id).await;
    assert!(page.body.contains("push_remote") && !page.body.contains("커밋하고 올리기</button>"), "{}", page.body);
    assert!(!page.body.contains("다시 올리기</button>"), "{}", page.body);
    let account = browser.get(&app.public(), "/account").await;
    let tree = git_out(&workspace(&app, &id), &["write-tree"]);
    let done = browser.submit(&app.public(), &publish_path(&id), &account.body, &[("tree", &tree), ("message", "올려 줘")]).await;
    assert_eq!(done.status, StatusCode::FORBIDDEN, "{}", done.body);
    let again = browser.submit(&app.public(), &format!("{}/push", publish_path(&id)), &account.body, &[]).await;
    assert_eq!(again.status, StatusCode::FORBIDDEN, "{}", again.body);
    assert_nothing_published(&repos, &id);
    assert!(events_of(&app, &id, "repo.committed").is_empty());

    // 저장소를 연결하지 않은 실행도 올릴 수 없다.
    let (plain, _) = start_remote_sop(&app, &kim, sop_args("빈 작업 폴더")).await;
    let page = open_publish(&mut browser, &app, &plain).await;
    assert!(page.body.contains("저장소를 연결한 실행이 아닙니다") && !page.body.contains("커밋하고 올리기</button>"), "{}", page.body);
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn another_member_cannot_publish() {
    let (app, repos) = publish_app("other", true);
    let kim = token_for(&app, "kim", "member").await;
    let (_, mut lee) = token_and_browser(&app, "lee", "member").await;
    let id = stopped_run(&app, &kim).await;
    let public = app.public();
    let page = lee.get(&public, &publish_path(&id)).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN, "{}", page.body);
    assert!(page.body.contains("시작한 사람") && !page.body.contains("feature.mjs"), "{}", page.body);
    let account = lee.get(&public, "/account").await;
    let tree = git_out(&workspace(&app, &id), &["write-tree"]);
    let done = lee.submit(&public, &publish_path(&id), &account.body, &[("tree", &tree), ("message", "남의 것")]).await;
    assert_eq!(done.status, StatusCode::FORBIDDEN, "{}", done.body);
    let again = lee.submit(&public, &format!("{}/push", publish_path(&id)), &account.body, &[]).await;
    assert_eq!(again.status, StatusCode::FORBIDDEN, "{}", again.body);
    assert_nothing_published(&repos, &id);
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn bearer_tokens_cannot_publish() {
    let (app, repos) = publish_app("bearer", true);
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = stopped_run(&app, &kim).await;
    let page = open_publish(&mut browser, &app, &id).await;
    let form = hidden_fields(&page.body);
    let mut pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    pairs.push(("message", "토큰으로"));
    let bearer = format!("Bearer {kim}");
    for uri in [publish_path(&id), format!("{}/push", publish_path(&id))] {
        let reply = post_form(&app, &uri, &[("authorization", &bearer)], &pairs).await;
        assert!(reply.location().starts_with("/login?"), "{uri}: {:?}", reply.headers);
    }
    let request = Request::get(publish_path(&id)).header("host", PUBLIC_HOST).header("authorization", &bearer).body(Body::empty()).unwrap();
    assert!(send_request(&app.public(), request).await.location().starts_with("/login?"));

    // 세션이 있어도 CSRF 토큰이 없거나 틀리거나 다른 출처에서 보낸 폼은 받지 않는다.
    let public = app.public();
    let tree = form.iter().find(|(k, _)| k == "tree").unwrap().1.clone();
    let without = browser.submit(&public, &publish_path(&id), "", &[("tree", &tree), ("message", "x")]).await;
    assert_eq!(without.status, StatusCode::FORBIDDEN, "{}", without.body);
    let wrong = browser.submit(&public, &publish_path(&id), "", &[("csrf", "x"), ("tree", &tree), ("message", "x")]).await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN, "{}", wrong.body);
    let push = browser.submit(&public, &format!("{}/push", publish_path(&id)), "", &[]).await;
    assert_eq!(push.status, StatusCode::FORBIDDEN, "{}", push.body);
    let cookies: Vec<String> = browser.jar.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let cookie = cookies.join("; ");
    let foreign = post_form(&app, &publish_path(&id), &[("cookie", &cookie), ("origin", "https://evil.example")], &pairs).await;
    assert_eq!(foreign.status, StatusCode::FORBIDDEN, "{}", foreign.body);
    assert_nothing_published(&repos, &id);
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn failed_push_keeps_the_commit_and_can_be_retried() {
    let (app, repos) = publish_app("retry", true);
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = stopped_run(&app, &kim).await;
    let branch = format!("nexus/{id}");
    let gone = repos.source.parent().unwrap().join("gone-origin.git");
    git(&repos.source, &["remote", "set-url", "origin", &slash(&gone)]);

    let page = open_publish(&mut browser, &app, &id).await;
    let failed = browser.submit(&app.public(), &publish_path(&id), &page.body, &[("message", "올리다 실패")]).await;
    assert_eq!(failed.status, StatusCode::BAD_GATEWAY, "{}", failed.body);
    assert!(failed.body.contains("올리지 못했습니다") && failed.body.contains("다시 올리기"), "{}", failed.body);
    assert!(!failed.body.contains("gone-origin"), "remote 주소(이 PC 의 경로)를 보이지 않는다: {}", failed.body);
    assert_no_local_paths(&app, &failed.body);
    // 커밋은 결과 브랜치에 남았고 올라가지 않았다.
    let commit = git_out(&repos.source, &["rev-parse", &branch]);
    assert_eq!(refs(&repos.origin), ["refs/heads/main"]);
    assert_eq!(events_of(&app, &id, "repo.committed").len(), 1);
    assert!(events_of(&app, &id, "repo.pushed").is_empty());
    // 실패는 계정 감사 기록에 남는다(실행 id 와 이유, 주소 없이).
    let failures: Vec<serde_json::Value> = account_audit(&app).into_iter().filter(|e| e["kind"] == "push.failed").collect();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0]["account_id"], "kim");
    let detail = failures[0]["detail"].as_str().unwrap();
    assert!(detail.starts_with(&id) && !detail.contains("gone-origin"), "{detail}");

    // 다시 열어도 올리지 않은 커밋이 있다고 알리고 "다시 올리기" 를 보여 준다.
    git(&repos.source, &["remote", "set-url", "origin", &slash(&repos.origin)]);
    let page = open_publish(&mut browser, &app, &id).await;
    assert!(page.body.contains("다시 올리기</button>"), "{}", page.body);
    let done = browser.submit(&app.public(), &format!("{}/push", publish_path(&id)), &page.body, &[]).await;
    assert_eq!(done.location(), publish_path(&id));
    assert_eq!(git_out(&repos.origin, &["rev-parse", &branch]), commit);
    let pushed = events_of(&app, &id, "repo.pushed");
    assert_eq!(pushed.len(), 1);
    assert_eq!(pushed[0]["by"]["accountId"], "kim");
    let page = open_publish(&mut browser, &app, &id).await;
    assert!(page.body.contains("올렸습니다") && !page.body.contains("다시 올리기</button>"), "{}", page.body);
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn publish_url_only_for_publishable_projects() {
    let pushable = repos("url-push");
    let plain = repos("url-plain");
    let toml = format!(
        "{}allow_host_runtime = true\n\n[[project]]\nid = \"shop\"\nname = \"가게\"\nrepo_path = \"{}\"\npush_remote = \"origin\"\n\n[[project]]\nid = \"plain\"\nname = \"그냥\"\nrepo_path = \"{}\"\n",
        remote_toml(),
        slash(&pushable.source),
        slash(&plain.source)
    );
    let app = app_with("publish-url", Some(&toml));
    std::fs::write(app.root.join("harness.toml"), "[sandbox]\nruntime = 'host'\nallowed_commands = ['node']\n").unwrap();
    let kim = token_for(&app, "kim", "member").await;
    let publish = |id: &str| Some(format!("{PUBLIC_URL}/publish/{id}"));

    let (shop, _) = start_remote_sop(&app, &kim, shop_args("올릴 수 있다")).await;
    let mut args = sop_args("올릴 수 없다");
    args["project"] = serde_json::json!("plain");
    let (other, _) = start_remote_sop(&app, &kim, args).await;
    let (empty, _) = start_remote_sop(&app, &kim, sop_args("저장소 없음")).await;
    for (id, expected) in [(&shop, publish(&shop)), (&other, None), (&empty, None)] {
        let (text, error) = tool_text(&mcp_call(&app, &kim, "get_changes", serde_json::json!({ "run_id": id })).await);
        assert!(!error, "{text}");
        assert_eq!(field(&text, "publish_url"), expected, "{text}");
        let (text, _) = tool_text(&mcp_call(&app, &kim, "get_run", serde_json::json!({ "run_id": id, "wait_seconds": 0 })).await);
        assert_eq!(field(&text, "publish_url"), expected, "{text}");
    }
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn publish_page_is_behind_the_host_guard() {
    let app = remote_app("publish-host");
    let public = app.public();
    for host in [Some("evil.example"), Some(LOCAL_HOST), Some("localhost:4788"), None] {
        for method in ["GET", "POST"] {
            let (status, _) = send(&public, method, "/publish/0123456789ab", host).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {host:?}");
        }
        let (status, _) = send(&public, "POST", "/publish/0123456789ab/push", host).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{host:?}");
    }
    // 세션이 없으면 로그인으로 보낸다.
    let (status, _) = send(&public, "GET", "/publish/0123456789ab", Some(PUBLIC_HOST)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
}

/// 리뷰 게이트 하나가 있는 SOP 와 그 시뮬레이션 대본. 리뷰어는 언제나 P1 을 남기고, 재작업 한도(1번)를 넘겨 실행이 실패로 끝난다.
fn add_p1_sop(app: &RemoteApp) {
    let sop = "id: p1-review\nname: P1 리뷰\ndescription: 리뷰 P1 이 남는다\nroles:\n  - { id: builder, name: Builder, title: 구현, kind: agent }\n  \
- { id: reviewer, name: Reviewer, title: 리뷰, kind: agent, access: read }\n  - { id: harness, name: Harness, title: 검증, kind: harness }\nsteps:\n  \
- { id: build, role: builder, title: 구현 }\n  - { id: review, role: reviewer, title: 코드 리뷰, gate: review, max_rounds: 1, rework: build }\n  \
- { id: exit, role: harness, title: 완료, gate: exit }\n";
    std::fs::write(app.root.join("sops/p1-review.yaml"), sop).unwrap();
    let script = "steps:\n  build:\n    attempts:\n      - - write: { path: src/app.mjs, content: \"export const v = 1;\\n\" }\n  review:\n    attempts:\n      \
- - finding: { priority: P1, path: src/app.mjs, line: 1, message: \"<b>검증</b>이 없습니다\" }\n";
    std::fs::write(app.root.join("sops/p1-review.sim.yaml"), script).unwrap();
}

#[tokio::test]
async fn open_review_p1_needs_the_checkbox() {
    let (app, repos) = publish_app("p1", true);
    add_p1_sop(&app);
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let args = serde_json::json!({ "sop_id": "p1-review", "goal": "P1 이 남는 실행", "project": "shop" });
    let (id, _) = start_remote_sop(&app, &kim, args).await;
    until_status(&app, &kim, &id, "failed").await;
    assert!(events_of(&app, &id, "review.checked").iter().all(|e| e["blocking"] == 1));

    // 남은 P1 지적을 리뷰어 에이전트의 말로 보여 주고(이스케이프), 확인 표시 칸을 둔다.
    let page = open_publish(&mut browser, &app, &id).await;
    for needle in ["리뷰어 에이전트", "&lt;b&gt;검증&lt;/b&gt;이 없습니다", "src/app.mjs:1", r#"name="p1_reviewed""#] {
        assert!(page.body.contains(needle), "{needle}: {}", page.body);
    }
    assert!(!page.body.contains("<b>검증"), "{}", page.body);
    // 확인 표시 없이 보낸 폼(손으로 만든 POST 포함)은 409 이고 아무것도 커밋하지 않는다.
    let public = app.public();
    let refused = browser.submit(&public, &publish_path(&id), &page.body, &[("message", "P1 무시")]).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert!(refused.body.contains("P1"), "{}", refused.body);
    assert_nothing_published(&repos, &id);
    assert!(events_of(&app, &id, "repo.committed").is_empty());

    let done = browser.submit(&public, &publish_path(&id), &page.body, &[("message", "P1 확인"), ("p1_reviewed", "true")]).await;
    assert_eq!(done.location(), publish_path(&id));
    assert!(refs(&repos.origin).contains(&format!("refs/heads/nexus/{id}")));
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn a_member_lowered_to_viewer_cannot_publish() {
    let (app, repos) = publish_app("viewer", true);
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = stopped_run(&app, &kim).await;
    let page = open_publish(&mut browser, &app, &id).await;
    app.gate().admin().set_role("kim", "viewer").unwrap();

    // 읽기는 되지만 버튼은 없고, 보내면 403 이다.
    let shown = open_publish(&mut browser, &app, &id).await;
    assert!(shown.body.contains("보는 사람(viewer)") && shown.body.contains("feature.mjs"), "{}", shown.body);
    assert!(!shown.body.contains("커밋하고 올리기</button>") && !shown.body.contains("다시 올리기</button>"), "{}", shown.body);
    let public = app.public();
    let done = browser.submit(&public, &publish_path(&id), &page.body, &[("message", "보는 사람")]).await;
    assert_eq!(done.status, StatusCode::FORBIDDEN, "{}", done.body);
    let again = browser.submit(&public, &format!("{}/push", publish_path(&id)), &page.body, &[]).await;
    assert_eq!(again.status, StatusCode::FORBIDDEN, "{}", again.body);
    assert_nothing_published(&repos, &id);
    assert!(events_of(&app, &id, "repo.committed").is_empty());
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn push_with_nothing_to_push_is_a_plain_answer() {
    let (app, repos) = publish_app("nothing", true);
    let (kim, mut browser) = token_and_browser(&app, "kim", "member").await;
    let id = stopped_run(&app, &kim).await;
    let page = open_publish(&mut browser, &app, &id).await;
    let public = app.public();
    let push = format!("{}/push", publish_path(&id));
    // 아직 커밋한 것이 없다.
    let early = browser.submit(&public, &push, &page.body, &[]).await;
    assert_eq!(early.status, StatusCode::CONFLICT, "{}", early.body);
    assert!(early.body.contains("올릴 커밋이 없습니다"), "{}", early.body);
    assert_nothing_published(&repos, &id);
    // 다 올린 뒤에도 같다.
    let done = browser.submit(&public, &publish_path(&id), &page.body, &[("message", "기능")]).await;
    assert_eq!(done.location(), publish_path(&id));
    let late = browser.submit(&public, &push, &page.body, &[]).await;
    assert_eq!(late.status, StatusCode::CONFLICT, "{}", late.body);
    assert_eq!(events_of(&app, &id, "repo.pushed").len(), 1);
    // 실패로 적지 않는다.
    assert!(!account_audit(&app).iter().any(|e| e["kind"] == "push.failed"), "{:?}", account_audit(&app));
    app.built.control.shutdown().await;
}

#[tokio::test]
async fn local_runs_have_no_publish_page() {
    let (app, _repos) = publish_app("local", true);
    let (_, mut browser) = token_and_browser(&app, "kim", "member").await;
    let local = start_local_run(&app).await;
    let public = app.public();
    let page = browser.get(&public, &publish_path(&local)).await;
    assert_eq!(page.status, StatusCode::NOT_FOUND, "{}", page.body);
    let account = browser.get(&public, "/account").await;
    let done = browser.submit(&public, &publish_path(&local), &account.body, &[("tree", "0"), ("message", "x")]).await;
    assert_eq!(done.status, StatusCode::NOT_FOUND, "{}", done.body);
    let again = browser.submit(&public, &format!("{}/push", publish_path(&local)), &account.body, &[]).await;
    assert_eq!(again.status, StatusCode::NOT_FOUND, "{}", again.body);
    app.built.control.shutdown().await;
}
