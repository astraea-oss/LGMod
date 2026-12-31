//! Sessions whose worker died, so that nothing removes the token from what the
//! game wrote afterwards. Unmounting still needs the user, who has to confirm
//! that the instance is closed; this does not.
use super::*;
use lgmfs::minecraft_reports::{Unchecked, redact_session};

const CHECKED: &str = "minecraft-redacted.json";
const INTERVAL: Duration = Duration::from_secs(20);

/// Checks at once, for what an earlier daemon left, and regularly from then on.
pub(crate) async fn watch(paths: Arc<AppPaths>, database: Arc<Database>) {
    loop {
        let (paths, database) = (paths.clone(), database.clone());
        let result = tokio::task::spawn_blocking(move || redact(&paths, &database)).await;
        if let Ok(Err(error)) = result {
            tracing::warn!(%error, "interrupted Minecraft sessions were not checked for tokens");
        }
        tokio::time::sleep(INTERVAL).await;
    }
}

fn redact(paths: &AppPaths, database: &Database) -> Result<()> {
    for document in database.minecraft_workspace_documents()? {
        // An unreadable one is reported when its instance is opened.
        let Ok(workspace) = serde_json::from_str::<Workspace>(&document) else {
            continue;
        };
        // Only the last session can be unfinished.
        let Some(id) = workspace.sessions.last() else {
            continue;
        };
        if abandoned(paths, id).is_some()
            && let Err(error) = redact_one(paths, id)
        {
            tracing::warn!(%error, session = %id, "the game's logs were not checked for tokens");
        }
    }
    Ok(())
}

/// Adds what was unchecked right after the game ended and is gone by now, so
/// that nobody can check it any more.
pub(crate) fn add_missed(plan: &Plan, unchecked: &mut Unchecked) {
    let Ok(file) = minecraft::plain_file(&plan.session_dir.join(CHECKED), 16 << 20) else {
        return;
    };
    let (Ok(missed), Some(game)) = (
        serde_json::from_reader::<_, Vec<(String, String)>>(file),
        &plan.instance.game_directory,
    ) else {
        return;
    };
    for (name, reason) in missed {
        if !unchecked.files.iter().any(|(known, _)| *known == name)
            && game.join(&name).symlink_metadata().is_err()
        {
            unchecked.files.push((name, reason));
        }
    }
}

/// The session, if its worker is gone and its files were not checked yet.
fn abandoned(paths: &AppPaths, id: &str) -> Option<Session> {
    if paths.sessions_dir.join(id).join(CHECKED).exists() {
        return None;
    }
    // A worker makes itself known before it does anything else.
    read_session(paths, id)
        .ok()
        .filter(|session| !matches!(session.state.as_str(), "finished" | "failed"))
        .filter(|session| {
            session
                .worker
                .as_ref()
                .is_some_and(|worker| !runtime::alive(worker))
        })
}

fn redact_one(paths: &AppPaths, id: &str) -> Result<()> {
    // The user may be recovering or deleting it just now.
    let _lock = lock()?;
    let Some(session) = abandoned(paths, id) else {
        return Ok(());
    };
    let plan = session_plan(paths, &session)?;
    if runtime::game_running(&plan)? {
        return Ok(());
    }
    let unchecked = redact_session(&plan, &Redactor::default());
    if !unchecked.in_use {
        // The user reads about these when the session is recovered.
        lgm_core::session_report::write_atomic(&plan.session_dir.join(CHECKED), &unchecked.files)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft_workspace::tests::{interrupted_session, setup};

    const LINE: &str = "java_command: Main --accessToken secret --version 1\n";

    #[test]
    fn a_session_without_its_worker_loses_the_token_once_java_has_ended() {
        let (_temp, paths, database, instances) = setup();
        let (game, state) = interrupted_session(&paths, &database, &instances);
        fs::create_dir(game.join("logs")).unwrap();
        let logs = ["hs_err_pid7.log", "logs/latest.log"].map(|name| game.join(name));
        for log in &logs {
            fs::write(log, LINE).unwrap();
        }
        let read = || logs.each_ref().map(|log| fs::read_to_string(log).unwrap());

        // The game outlived its worker.
        let java = game.join("java");
        fs::copy("/bin/sleep", &java).unwrap();
        let mut running = Command::new(&java)
            .arg("60")
            .current_dir(&game)
            .spawn()
            .unwrap();
        redact(&paths, &database).unwrap();
        assert_eq!(read(), [LINE, LINE]);
        running.kill().unwrap();
        running.wait().unwrap();

        redact(&paths, &database).unwrap();
        let cleaned = LINE.replace("secret", "[redacted]");
        assert_eq!(read(), [cleaned.as_str(), cleaned.as_str()]);
        // The user still decides about the rest.
        let session: Session = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
        assert_eq!(session.state, "running");

        // Done once; a later game of another launcher is not LGMod's to check.
        fs::write(&logs[1], LINE).unwrap();
        redact(&paths, &database).unwrap();
        assert_eq!(read()[1], LINE);
    }

    #[test]
    fn a_live_worker_keeps_its_session_to_itself() {
        let (_temp, paths, database, instances) = setup();
        let (game, state) = interrupted_session(&paths, &database, &instances);
        fs::write(game.join("hs_err_pid7.log"), LINE).unwrap();
        let mut session: Session = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
        session.worker = Some(runtime::process(std::process::id()).unwrap());
        lgm_core::session_report::write_atomic(&state, &session).unwrap();
        redact(&paths, &database).unwrap();
        assert_eq!(
            fs::read_to_string(game.join("hs_err_pid7.log")).unwrap(),
            LINE
        );
    }

    #[test]
    fn a_game_whose_java_has_another_name_still_counts_as_running() {
        let (_temp, paths, database, instances) = setup();
        let (game, state) = interrupted_session(&paths, &database, &instances);
        let report = game.join("hs_err_pid7.log");
        fs::write(&report, LINE).unwrap();
        let java = game.join("my-jvm");
        fs::copy("/bin/sleep", &java).unwrap();
        let mut running = Command::new(&java).arg("60").spawn().unwrap();
        let mut session: Session = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
        session.game = Some(runtime::process(running.id()).unwrap());
        lgm_core::session_report::write_atomic(&state, &session).unwrap();

        redact(&paths, &database).unwrap();
        let untouched = fs::read_to_string(&report).unwrap();
        let plan = session_plan(&paths, &session).unwrap();
        let recovered = lgmfs::minecraft::recover(&plan, &Redactor::default());
        running.kill().unwrap();
        running.wait().unwrap();
        assert_eq!(untouched, LINE);
        assert!(recovered.unwrap_err().to_string().contains("still running"));

        redact(&paths, &database).unwrap();
        assert!(!fs::read_to_string(&report).unwrap().contains("secret"));
    }

    #[test]
    fn recovery_still_names_what_was_unchecked_and_is_gone_now() {
        let (_temp, paths, database, instances) = setup();
        let (game, state) = interrupted_session(&paths, &database, &instances);
        fs::create_dir(game.join("logs")).unwrap();
        let elsewhere = instances.join("elsewhere.log");
        fs::write(&elsewhere, LINE).unwrap();
        for name in ["gone.log", "kept.log"] {
            std::os::unix::fs::symlink(&elsewhere, game.join("logs").join(name)).unwrap();
        }
        redact(&paths, &database).unwrap();
        fs::remove_file(game.join("logs/gone.log")).unwrap();
        let session: Session = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
        let plan = session_plan(&paths, &session).unwrap();
        let mut unchecked = lgmfs::minecraft::recover(&plan, &Redactor::default()).unwrap();
        add_missed(&plan, &mut unchecked);
        let names: Vec<_> = unchecked
            .files
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(names, ["logs/kept.log", "logs/gone.log"]);
    }
}
