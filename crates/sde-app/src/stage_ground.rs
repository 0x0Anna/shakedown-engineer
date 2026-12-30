//! The stage's own ground under the car view: finding the stage a recording
//! was driven on, reading its ground on a worker thread, and saying what is
//! shown and why.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sde_acr::baked::StageMesh;
use sde_acr::import::{self, Which};
use sde_acr::install::{GameInstall, Retoc};
use sde_gis::{
    acr_ground, driven_stage, Corridor, DrivenStage, GroundBuilder, GroundMesh, RoadSurface,
    StageProbe, TrackPath,
};
use sde_rbr::RbrError;
use slint::ComponentHandle;

use super::{car_panel, AppState, AppWindow};

/// Ground further than this from the route is not kept. The view reaches 35 m
/// ahead of the car.
const REACH_M: f64 = 45.0;
/// For the whole import: modded stages are some 100 MB each.
const IMPORT_LIMIT: Duration = Duration::from_secs(10 * 60);
const ONLY_ROAD: &str = "so only the path driven is shown.";

/// The ground along the route.
pub struct Ground3d {
    pub mesh: GroundMesh,
    /// Which of it is road, if that can be told.
    pub road: Option<RoadSurface>,
}

/// What a search came back with.
#[derive(Default)]
struct Found {
    ground: Option<Ground3d>,
    text: String,
    /// The game's stages have not been read yet, and can be.
    can_import: bool,
}

type Inbox = Arc<Mutex<Option<Found>>>;

/// The ground of the loaded recording.
#[derive(Default)]
pub struct StageGround {
    recording: Option<PathBuf>,
    ground: Option<Ground3d>,
    /// Where the running search leaves its answer. A search for an earlier
    /// recording has another one, which nobody reads any more.
    inbox: Option<Inbox>,
}

impl StageGround {
    pub fn found(&self) -> Option<&Ground3d> {
        self.ground.as_ref()
    }
}

enum Search {
    Rbr {
        maps_dir: PathBuf,
        stage: u32,
    },
    Acr {
        probe: StageProbe,
        cache: PathBuf,
        /// Read the game's stages if that has not been done.
        import: bool,
    },
}

pub fn connect(window: &AppWindow, state: &Rc<RefCell<AppState>>) {
    let (weak, held) = (window.as_weak(), state.clone());
    window.on_scene_ground_found(move || {
        if let Some(window) = weak.upgrade() {
            found(&window, &held);
        }
    });
    let (weak, held) = (window.as_weak(), state.clone());
    window.on_scene_import(move || {
        if let Some(window) = weak.upgrade() {
            search(&window, &held, true);
        }
    });
}

/// Look for the ground of a recording that was just opened.
pub fn open(window: &AppWindow, state: &Rc<RefCell<AppState>>, recording: &Path) {
    state.borrow_mut().stage_ground = StageGround {
        recording: Some(recording.to_path_buf()),
        ..StageGround::default()
    };
    search(window, state, false);
}

/// Look again, for instance because the RBR install is known now.
pub fn search_again(window: &AppWindow, state: &Rc<RefCell<AppState>>) {
    search(window, state, false);
}

fn search(window: &AppWindow, state: &Rc<RefCell<AppState>>, import: bool) {
    let mut state = state.borrow_mut();
    let state = &mut *state;
    state.stage_ground.inbox = None;
    window.set_scene_can_import(false);
    let what = what_to_search(state, import);
    let (search, path) = match what {
        Ok(found) => found,
        Err(why) => return window.set_scene_note_text(why.into()),
    };
    let doing = if import {
        "Reading the stages from the game. This takes some seconds."
    } else {
        "Looking for the ground of this stage..."
    };
    window.set_scene_note_text(doing.into());

    let inbox = Inbox::default();
    let (weak, slot) = (window.as_weak(), inbox.clone());
    let worker = std::thread::Builder::new().name("stage-ground".into());
    let started = worker.spawn(move || {
        let answer = search.run(&path);
        if let Ok(mut slot) = slot.lock() {
            *slot = Some(answer);
        }
        // Fails only when the app is closing.
        let _ = weak.upgrade_in_event_loop(|window| window.invoke_scene_ground_found());
    });
    match started {
        Ok(_) => state.stage_ground.inbox = Some(inbox),
        Err(e) => window.set_scene_note_text(format!("Could not look for the ground: {e}.").into()),
    }
}

/// The search for the loaded recording and its route, or why there is none.
fn what_to_search(state: &AppState, import: bool) -> Result<(Search, TrackPath), String> {
    let nothing = String::new;
    let session = state.session.as_ref().ok_or_else(nothing)?;
    let recording = state.stage_ground.recording.as_deref();
    let recording = recording.ok_or_else(nothing)?;
    // All of it, as any part can be picked to be shown.
    let path = TrackPath::from_session(session, session.full_range())
        .or_else(|_| TrackPath::from_session(session, session.default_range()))
        .map_err(|_| nothing())?;
    if let Some(stage) = sde_rbr::stage_id_in_recording(recording) {
        let Some(paths) = state.install_paths.as_ref() else {
            return Err(format!("The RBR install root is not set, {ONLY_ROAD}"));
        };
        let maps_dir = paths.maps_dir.clone();
        return Ok((Search::Rbr { maps_dir, stage }, path));
    }
    let Some(probe) = StageProbe::new(session) else {
        return Err(format!(
            "This recording does not tell which stage it is from, {ONLY_ROAD}"
        ));
    };
    let cache = sde_app::config::cache_dir(|name| std::env::var_os(name));
    let cache = cache.ok_or_else(|| format!("There is no folder for stages, {ONLY_ROAD}"))?;
    let cache = cache.join("acr-stages");
    let search = Search::Acr {
        probe,
        cache,
        import,
    };
    Ok((search, path))
}

fn found(window: &AppWindow, state: &Rc<RefCell<AppState>>) {
    let answer = {
        let mut state = state.borrow_mut();
        let ground = &mut state.stage_ground;
        // Nothing is there if this is from a search no longer wanted.
        let answer = ground.inbox.as_ref().and_then(|i| i.lock().ok()?.take());
        let Some(answer) = answer else { return };
        ground.inbox = None;
        ground.ground = answer.ground;
        (answer.text, answer.can_import)
    };
    window.set_scene_note_text(answer.0.into());
    window.set_scene_can_import(answer.1);
    car_panel::redraw(window, state);
}

impl Found {
    /// `materials` has the surface of each part of the ground.
    fn ground<M: Eq + Hash>(
        mesh: GroundMesh,
        path: &TrackPath,
        materials: &[M],
        stage: &str,
    ) -> Self {
        if mesh.triangle_count() == 0 {
            return Self::none(format!(
                "The stage has no ground along this route, {ONLY_ROAD}"
            ));
        }
        let road = RoadSurface::find(&mesh, path, materials);
        let text = if road.is_some() {
            format!("Magenta is the path driven, grey the road, green the ground of {stage}.")
        } else {
            format!("Magenta is the path driven, green the ground of {stage}.")
        };
        Self {
            ground: Some(Ground3d { mesh, road }),
            text: format!("{text} To scale."),
            can_import: false,
        }
    }

    fn none(text: String) -> Self {
        Self {
            text,
            ..Self::default()
        }
    }
}

impl Search {
    fn run(self, path: &TrackPath) -> Found {
        let near = Corridor::along(path, REACH_M);
        match self {
            Self::Rbr { maps_dir, stage } => rbr(&maps_dir, stage, path, near),
            Self::Acr {
                probe,
                cache,
                import,
            } => acr(&probe, &cache, import, path, near)
                .unwrap_or_else(|why| Found::none(format!("{why}, {ONLY_ROAD}"))),
        }
    }
}

fn rbr(maps_dir: &Path, stage: u32, path: &TrackPath, near: Corridor) -> Found {
    // Which weather was driven is not in the recording. The ground is the
    // same in all of them.
    let Some(files) = sde_rbr::find_stage_files(maps_dir, stage, None) else {
        return Found::none(format!(
            "Stage {stage} has no ground file in the RBR install, {ONLY_ROAD}"
        ));
    };
    match sde_rbr::read_ground_mesh(&files.ground_mesh) {
        Ok(mesh) => {
            let mut by_material: BTreeMap<[u8; 2], Vec<[u32; 3]>> = BTreeMap::new();
            for (material, triangle) in mesh.materials.iter().zip(&mesh.triangles) {
                by_material.entry(*material).or_default().push(*triangle);
            }
            let mut builder = GroundBuilder::near(near);
            for triangles in by_material.values() {
                builder.add_part(&mesh.vertices, triangles);
            }
            let materials: Vec<[u8; 2]> = by_material.into_keys().collect();
            Found::ground(builder.build(), path, &materials, &format!("stage {stage}"))
        }
        Err(RbrError::ProtectedStage) => Found::none(format!(
            "The author of stage {stage} has protected its ground, {ONLY_ROAD}"
        )),
        Err(e) => Found::none(format!(
            "The ground of stage {stage} can't be read ({e}), {ONLY_ROAD}"
        )),
    }
}

fn acr(
    probe: &StageProbe,
    cache: &Path,
    import: bool,
    path: &TrackPath,
    near: Corridor,
) -> Result<Found, String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let game = GameInstall::find(None).map_err(|e| text(&e))?;
    let mut known = import::cached_stages(&game, cache).map_err(|e| text(&e))?;
    let mut skipped = 0;
    if import && !known.complete {
        let retoc = Retoc::find(None).map_err(|e| text(&e))?;
        let done =
            import::import(&game, &retoc, cache, Which::All, IMPORT_LIMIT).map_err(|e| text(&e))?;
        skipped = done.skipped.len();
        known.stages = done.stages;
    } else if !known.complete && known.stages.is_empty() {
        // Checked before offering it, as the button would do nothing else.
        return Ok(match Retoc::find(None) {
            Ok(_) => Found {
                can_import: true,
                ..Found::none(
                    "The ground beside the road can be read from the game's files. That is needed \
                     once per game version, and takes some seconds and 1.1 GB."
                        .into(),
                )
            },
            Err(e) => Found::none(format!(
                "Reading the ground from the game's files needs the program retoc ({e}), {ONLY_ROAD}"
            )),
        });
    }

    // One at a time: a stage takes 100 MB.
    let share = |path: &Path| StageMesh::open(path).map_or(0.0, |stage| probe.share_on(&stage));
    let shares: Vec<f64> = known.stages.iter().map(|s| share(&s.path)).collect();
    let stage = match driven_stage(&shares) {
        DrivenStage::One(i) => &known.stages[i],
        DrivenStage::Several(all) => &known.stages[all[0]],
        DrivenStage::None => {
            let mut why = String::from("This was driven on none of the game's stages");
            if skipped > 0 {
                why.push_str(&format!(" ({skipped} modded files could not be read)"));
            }
            return Err(why);
        }
    };
    let mesh = StageMesh::open(&stage.path).map_err(|e| text(&e))?;
    let materials: Vec<i32> = mesh.colliders().map(|c| c.material()).collect();
    let ground = acr_ground(&mesh, Some(near));
    Ok(Found::ground(ground, path, &materials, &stage.name))
}
