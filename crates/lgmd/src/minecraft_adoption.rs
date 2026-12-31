//! Adopts an external instance into a native one, as an Operation. Decides when
//! that is allowed, and carries the workspace over. How the files stay safe is
//! described in [`lgm_core::minecraft_adopt`].
use super::*;
use crate::{
    database::StoredOperation,
    operations::{self, Finished, Handle},
};
use anyhow::anyhow;
use lgm_core::{
    minecraft_adopt::{Adoption, Mode, Observer, Request, unfinished},
    minecraft_instance::DiscoveryIssue,
};
use lgm_proto::daemon::StartMinecraftAdoptionRequest;
use lgmfs::reservation::ReservationStore;

pub(crate) const KIND: &str = "minecraft_adoption";

/// Nothing may change an instance, or start it, while its files are copied.
pub(crate) fn ensure_none(database: &Database, game_id: &str) -> Result<()> {
    if database.active_operation_of(KIND, game_id)?.is_some() {
        bail!("This instance is being adopted; wait until that is finished or cancel it");
    }
    Ok(())
}

pub(crate) fn start(
    paths: Arc<AppPaths>,
    database: Arc<Database>,
    request: StartMinecraftAdoptionRequest,
) -> Result<StoredOperation> {
    let id: GameId = request.game_id.parse()?;
    if Origin::of(&id).is_none_or(|origin| !origin.capabilities().can_adopt) {
        bail!("Only instances of other launchers can be adopted");
    }
    operations::start(
        database.clone(),
        KIND,
        id.as_str(),
        move |handle| async move {
            tokio::task::spawn_blocking(move || {
                Work {
                    paths: &paths,
                    database: &database,
                    move_to_trash: &|directory| {
                        trash::delete(directory).context("Could not move it to the system Trash")
                    },
                }
                .run(handle, &request, None)
            })
            .await?
        },
    )
    .context("This instance is already being adopted")
}

struct Work<'a> {
    paths: &'a AppPaths,
    database: &'a Database,
    move_to_trash: &'a dyn Fn(&Path) -> Result<()>,
}

impl Work<'_> {
    fn run(
        &self,
        mut handle: Handle,
        request: &StartMinecraftAdoptionRequest,
        observer: Option<Observer>,
    ) -> Result<Finished> {
        handle.report(0, 0, "Checking the instance")?;
        let mode = if request.move_files {
            Mode::Move
        } else {
            Mode::Copy
        };
        let find =
            || instances::resolve(self.paths, &request.game_id, &request.instances_directory);
        let mut held = Some(lock()?);
        let instance = find()?;
        let game = instance
            .game_directory
            .clone()
            .context("This instance has no game folder to adopt")?;
        let workspace = load(self.database, &instance)?;
        if instance.instance_directory != Path::new(&request.instance_directory) {
            bail!("The instance is in another folder now; refresh the list");
        }
        if !instance.warnings.is_empty() {
            bail!(
                "LGMod cannot take over everything in this instance: {}",
                instance.warnings.join("; ")
            );
        }
        if let Some(problem) = minecraft_launcher_settings::direct_launch_problem(&instance)? {
            bail!(problem);
        }
        minecraft_launch::ensure_none(self.database, instance.game_id.as_str())?;
        let directories = [instance.instance_directory.as_path(), game.as_path()];
        ensure_unused(self.paths, &workspace.sessions, directories, "adopting it")?;
        let runtime = launch_settings(self.database, &instance)?;
        let operation = format!("adopt-instance-{}", Uuid::new_v4());
        let token = Uuid::new_v4().to_string();
        let mut adoption = Adoption::begin(
            Request {
                data_dir: &self.paths.data_dir,
                source: &instance,
                mode,
                runtime,
                operation: &operation,
                token: &token,
            },
            |id| {
                Ok(self
                    .database
                    .minecraft_workspace(&format!("minecraft:{id}"))?
                    .is_none())
            },
            observer,
        )?;
        let reservations = ReservationStore::open(&self.paths.reservations_dir)?;
        let result = (|| {
            // Refused while a session or another tool uses any of these files.
            reservations.acquire(
                &operation,
                &token,
                &[instance.instance_directory.clone(), adoption.staging()],
            )?;
            adoption.observe("reserved")?;
            handle.check()?;
            if mode == Mode::Copy || !adoption.take_over()? {
                // The operation itself keeps everything else away from the
                // instance, so other instances need not wait.
                held = None;
                adoption.copy(&mut |done, total| {
                    handle.tick(done >> 10, total >> 10, "Copying the instance")
                })?;
                handle.report(0, 0, "Finishing")?;
                held = Some(lock()?);
                adoption.ensure_unchanged()?;
                ensure_unused(self.paths, &workspace.sessions, directories, "adopting it")?;
            } else if !runtime::java_processes(&adoption.staged_game())?.is_empty() {
                bail!("This Minecraft instance was started while it was moved; close it first");
            }
            let document =
                serde_json::to_string(&carried_over(&workspace, &game, &adoption.staged_game()))?;
            let adopted = adoption.publish(document)?;
            self.register(&adoption)?;
            Ok(adopted)
        })();
        let adopted = match result {
            Ok(adopted) => adopted,
            Err(error) => {
                let undone = adoption.roll_back(|| reservations.release(&operation, &token));
                // Also when it stays: the journal remembers it for the next start.
                let _ = reservations.release(&operation, &token);
                return Err(match undone {
                    Ok(()) => error,
                    Err(left) => anyhow!(
                        "{error:#}. The original could not be restored yet, and LGMod tries \
                         again when it starts: {left:#}"
                    ),
                });
            }
        };
        // Nothing below may undo it any more, nor turn it into a failure.
        drop(held);
        let kept = self.complete(adoption, workspace.prepared.as_ref(), &reservations);
        Ok(Finished {
            result_id: adopted.game_id.to_string(),
            message: match (mode, kept) {
                (_, Some(kept)) => format!("Adopted {}. {kept}", adopted.name),
                (Mode::Copy, None) => format!("Copied {} into LGMod", adopted.name),
                (Mode::Move, None) => format!("Moved {} into LGMod", adopted.name),
            },
        })
    }

    /// Saves the committed workspace. Safe to repeat.
    fn register(&self, adoption: &Adoption) -> Result<()> {
        let document = adoption
            .published()
            .context("The adoption is not committed")?
            .to_owned();
        let directory = adoption.directory();
        let source = adoption.source().to_owned();
        let source_id = adoption.source_id().to_string();
        let replaced = match adoption.mode() {
            Mode::Move => Some((
                source_id.as_str(),
                source.to_str().context("Non-UTF8 instance directory")?,
            )),
            Mode::Copy => None,
        };
        self.database.adopt_minecraft_workspace(
            adoption.game_id()?.as_str(),
            directory.to_str().context("Non-UTF8 instance directory")?,
            &document,
            replaced,
        )
    }

    /// What is left after the commit point. Returns what the user should know
    /// about an original that could not be removed.
    fn complete(
        &self,
        mut adoption: Adoption,
        prepared: Option<&Prepared>,
        reservations: &ReservationStore,
    ) -> Option<String> {
        let mut kept = None;
        // Past the commit point, only a crash still matters to tests.
        let _ = adoption.observe("registered");
        if adoption.leaves_original() && adoption.source().exists() {
            let source = adoption.source().to_owned();
            let game = adoption.source_game();
            let result = adoption
                .ensure_unchanged()
                // A game started in the meantime plays the original.
                .and_then(|()| ensure_unused(self.paths, &[], [&source, &game], "removing it"))
                .and_then(|()| (self.move_to_trash)(&source));
            if let Err(error) = result {
                kept = Some(format!(
                    "The original is still at {}: {error:#}",
                    source.display()
                ));
            }
        }
        if adoption.mode() == Mode::Move
            && let Some(prepared) = prepared
            && Uuid::parse_str(&prepared.session_id).is_ok()
        {
            // Its plan only describes the folder that is gone.
            let _ = fs::remove_dir_all(self.paths.sessions_dir.join(&prepared.session_id));
        }
        let _ = adoption.observe("original removed");
        // The journal goes last: without it, nothing would release this later.
        let released = reservations.release(adoption.operation(), adoption.token());
        let _ = adoption.observe("released");
        if let Err(error) = released.and_then(|()| adoption.finish()) {
            tracing::warn!(%error, "a finished adoption is checked again at the next start");
        }
        kept
    }
}

/// The new instance's workspace: the same mods, choices and Modrinth matches.
/// Sessions and the prepared plan refer to the old folder and stay behind.
fn carried_over(workspace: &Workspace, old_game: &Path, new_game: &Path) -> Workspace {
    let mut carried = Workspace {
        prepared: None,
        sessions: vec![],
        frozen_inventory: None,
        // Now in instance.json.
        runtime: RuntimeSettings::default(),
        last_played: 0,
        launcher: None,
        ..workspace.clone()
    };
    for (id, record) in &mut carried.modrinth {
        let Some(filename) = id.strip_prefix("external:") else {
            continue;
        };
        let place = |game: &Path| game.join("mods").join(filename);
        let copy = place(new_game);
        if record.current(&copy) || !record.current(&place(old_game)) {
            continue;
        }
        // The match belongs to the contents. Only the file is another one.
        if let (Some(known), Ok(identity)) = (&mut record.identity, modrinth::identity(&copy))
            && known.sha512 == identity.sha512
        {
            *known = identity;
        }
    }
    carried
}

/// Completes or undoes what an earlier daemon did not finish. Runs before any
/// request is accepted.
pub(crate) fn recover(paths: &AppPaths, database: &Database) -> Result<()> {
    recover_with(paths, database, &|directory| {
        trash::delete(directory).context("Could not move it to the system Trash")
    })
}

fn recover_with(
    paths: &AppPaths,
    database: &Database,
    move_to_trash: &dyn Fn(&Path) -> Result<()>,
) -> Result<()> {
    let _lock = lock()?;
    let work = Work {
        paths,
        database,
        move_to_trash,
    };
    let reservations = ReservationStore::open(&paths.reservations_dir)?;
    for adoption in unfinished(&paths.data_dir)? {
        let result = adoption.and_then(|adoption| {
            let (operation, token) = (adoption.operation().to_owned(), adoption.token().to_owned());
            if adoption.published().is_some() {
                work.register(&adoption)?;
                if let Some(kept) = work.complete(adoption, None, &reservations) {
                    tracing::warn!("{kept}");
                }
                Ok(())
            } else {
                adoption.roll_back(|| reservations.release(&operation, &token))
            }
        });
        if let Err(error) = result {
            tracing::warn!("an interrupted adoption needs attention: {error:#}");
        }
    }
    Ok(())
}

/// Interrupted adoptions that could be neither completed nor undone.
pub(crate) fn issues(paths: &AppPaths, database: &Database) -> Result<Vec<DiscoveryIssue>> {
    if !database.active_operations(KIND)?.is_empty() {
        return Ok(vec![]);
    }
    Ok(unfinished(&paths.data_dir)?
        .into_iter()
        .map(|adoption| match adoption {
            Ok(adoption) => DiscoveryIssue {
                instance_id: adoption.source_id().local_id().to_owned(),
                detail: format!(
                    "Adopting this instance was interrupted. Its files are safe in {} or {}. \
                     LGMod tries to restore it each time its background service starts",
                    adoption.source().display(),
                    adoption.staging().display()
                ),
            },
            Err(error) => DiscoveryIssue {
                instance_id: "adoption".into(),
                detail: format!("{error:#}"),
            },
        })
        .collect())
}

#[cfg(test)]
#[path = "minecraft_adoption_tests.rs"]
mod tests;
