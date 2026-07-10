mod common;

use std::error::Error;

use common::{stdout, CliHarness};

#[test]
fn failed_implicit_web_share_creation_rolls_back_auto_session() -> Result<(), Box<dyn Error>> {
    let harness = CliHarness::new("web-share-auto-session-rollback")?;
    let failed = harness.run(&["web-share", "--ttl", "0", "--spectator-only", "--no-pin"])?;
    assert!(!failed.status.success(), "zero TTL creation must fail");

    let listed = harness.run(&["list-sessions", "-F", "#{session_name}"])?;
    let sessions = stdout(&listed);
    assert!(
        !sessions.lines().any(|name| name.starts_with("web-share-")),
        "failed creation leaked an implicit session: {sessions:?}"
    );
    Ok(())
}
