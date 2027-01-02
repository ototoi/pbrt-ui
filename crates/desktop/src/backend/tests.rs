use super::*;
use image::GenericImageView as _;

#[test]
fn preview_key_changes_with_revision_or_active_scene() {
    let project = json!({
        "project_id":"p",
        "revision":"r1",
        "activation":"a1"
    });
    let same_scene = json!("scene-a");
    let first = project_preview_key(&project, &same_scene);
    assert_eq!(first, project_preview_key(&project, &same_scene));
    assert_ne!(first, project_preview_key(&project, &json!("scene-b")));
    let changed_revision = json!({"project_id":"p","revision":"r2","activation":"a1"});
    assert_ne!(first, project_preview_key(&changed_revision, &same_scene));
}

/// `PreviewKind::of_entry` says which Contents entries preview
/// at all — textures, materials and image assets — and every kind maps to
/// its wire method and the id field of both directions.
#[test]
fn preview_kind_classifies_contents_entries_and_maps_the_wire_identity() {
    let texture = json!({"kind":"resource","resource_kind":"texture","id":"t"});
    let material = json!({"kind":"resource","resource_kind":"material","id":"m"});
    assert_eq!(PreviewKind::of_entry(&texture), Some(PreviewKind::Texture));
    assert_eq!(
        PreviewKind::of_entry(&material),
        Some(PreviewKind::Material)
    );
    for media_type in protocol::project::IMAGE_PREVIEW_MEDIA_TYPES {
        let image = json!({"kind":"asset","media_type":media_type,"id":"a"});
        assert_eq!(
            PreviewKind::of_entry(&image),
            Some(PreviewKind::ImageAsset),
            "{media_type} previews as an image"
        );
    }
    // Everything else stays an icon: other resources, non-image assets,
    // scenes, folders and unregistered files.
    for entry in [
        json!({"kind":"resource","resource_kind":"medium","id":"md"}),
        json!({"kind":"resource","resource_kind":"object_definition","id":"od"}),
        json!({"kind":"asset","media_type":"application/x-ply","id":"ply"}),
        json!({"kind":"asset","id":"no-media-type"}),
        json!({"kind":"scene","id":"s"}),
        json!({"kind":"folder","location":"Images"}),
        json!({"kind":"unregistered","id":"u"}),
        json!({}),
    ] {
        assert_eq!(PreviewKind::of_entry(&entry), None, "{entry}");
    }
    assert_eq!(PreviewKind::Texture.method(), Method::ProjectPreviewTexture);
    assert_eq!(PreviewKind::Texture.id_field(), "resource_id");
    assert_eq!(
        PreviewKind::Material.method(),
        Method::ProjectPreviewMaterial
    );
    assert_eq!(PreviewKind::Material.id_field(), "resource_id");
    assert_eq!(
        PreviewKind::ImageAsset.method(),
        Method::ProjectPreviewAsset
    );
    assert_eq!(PreviewKind::ImageAsset.id_field(), "asset_id");
}

#[test]
fn foreground_job_rows_close_on_every_terminal_state_and_stop_cancel_spam() {
    for state in ["succeeded", "failed", "cancelled"] {
        assert!(
            super::results::foreground_job_row(
                "job-a",
                "Import scene",
                &json!({"state":state,"phase":"done"})
            )
            .is_none()
        );
    }
    let running = super::results::foreground_job_row(
        "job-a",
        "Import scene",
        &json!({"state":"running","phase":"parse"}),
    )
    .unwrap();
    assert_eq!(running["job_id"], "job-a");
    assert_eq!(running["phase"], "parse");
    assert_eq!(running["can_cancel"], true);
    let cancelling = super::results::foreground_job_row(
        "job-a",
        "Import scene",
        &json!({"state":"cancelling","phase":"parse"}),
    )
    .unwrap();
    assert_eq!(cancelling["can_cancel"], false);
}

#[test]
fn only_first_activation_or_active_scene_previews_join_foreground_jobs() {
    assert!(super::state_sync::should_foreground_project_preview(
        true, false
    ));
    assert!(super::state_sync::should_foreground_project_preview(
        false, true
    ));
    assert!(!super::state_sync::should_foreground_project_preview(
        false, false
    ));
}

#[test]
fn preview_slots_use_the_project_library_or_cache_library() {
    let base = tempfile::tempdir().unwrap();
    let project = base.path().join("project");
    let cache = base.path().join("cache");
    let reference = json!({"project_id":"a-b9","activation":12});
    let in_project =
        super::state_sync::preview_slot_path(&reference, Some(&project), Some(&cache)).unwrap();
    assert_eq!(
        in_project.parent().unwrap(),
        project.join("Library/Preview")
    );
    assert!(
        in_project
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains("-ab9-12")
    );

    let without_folder =
        super::state_sync::preview_slot_path(&reference, None, Some(&cache)).unwrap();
    assert_eq!(
        without_folder.parent().unwrap(),
        cache.join("Library/Preview")
    );
    assert!(super::state_sync::preview_slot_path(&reference, None, None).is_none());
}

#[test]
fn activation_change_retires_the_previous_preview_slot_and_store() {
    let (temp, host, first_project) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let core = host.handle();
    let (mut display, _updates, _gpu_results, _gpu_requests) =
        display_with_gpu_channels(core.clone());
    display.sync_state();
    display.preview_update = None;
    display.fallback_preview_package();
    let first_job = display.project_preview_job.as_ref().unwrap().0.clone();
    assert_eq!(
        wait_job(&core, json!({"job_id":first_job}))["state"],
        "succeeded"
    );
    display.poll_project_preview();
    let first_slot = super::state_sync::preview_slot_path(
        &first_project,
        Some(&temp.path().join("project")),
        None,
    )
    .unwrap();
    let first_store = super::preview_sweep::store_path_for_slot(&first_slot);
    assert!(first_slot.is_dir());
    assert!(first_store.is_dir());
    let stored_blob_count = std::fs::read_dir(&first_store).unwrap().count();

    request(
        &core,
        Method::ProjectApply,
        json!({"project":first_project,"edits":[
            {"kind":"create_folder","path":"Materials/Unused"}
        ]}),
    )
    .unwrap();
    display.sync_state();
    let second_edit_job = display.project_preview_job.as_ref().unwrap().0.clone();
    assert_eq!(
        wait_job(&core, json!({"job_id":second_edit_job}))["state"],
        "succeeded"
    );
    display.poll_project_preview();
    assert_eq!(
        std::fs::read_dir(&first_store).unwrap().count(),
        stored_blob_count,
        "the second edit reuses the activation's existing store entries"
    );

    let second_source = temp.path().join("second.pbrt");
    std::fs::write(&second_source, "WorldBegin\nShape \"disk\"\nWorldEnd\n").unwrap();
    let current = request(&core, Method::ProjectGetState, json!({})).unwrap();
    let opened = request(
        &core,
        Method::ProjectImport,
        json!({"source_path":second_source,"destination":temp.path().join("second-project"),"expected_current":current["context"],"discard_unsaved":true}),
    )
    .unwrap();
    assert_eq!(wait_job(&core, opened)["state"], "succeeded");
    display.sync_state();
    assert!(!first_slot.exists(), "retired activation slot was removed");
    assert!(
        !first_store.exists(),
        "retired activation store was removed"
    );
    let second_job = display.project_preview_job.as_ref().unwrap().0.clone();
    assert_eq!(
        wait_job(&core, json!({"job_id":second_job}))["state"],
        "succeeded"
    );
}

#[test]
fn closing_a_project_releases_its_preview_base_lock() {
    let (temp, host, _project) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let core = host.handle();
    let (mut display, _updates) = bare_display(core.clone());
    display.sync_state();
    display.preview_update = None;
    display.fallback_preview_package();
    let job = display.project_preview_job.as_ref().unwrap().0.clone();
    assert_eq!(wait_job(&core, json!({"job_id":job}))["state"], "succeeded");
    display.poll_project_preview();

    let base = temp.path().join("project/Library/Preview");
    let owner = base.join(format!("pbrt-ui-preview-{}.owner", std::process::id()));
    assert!(owner.is_file());
    let probe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&owner)
        .unwrap();
    let state = request(&core, Method::ProjectGetState, json!({})).unwrap();
    request(
        &core,
        Method::ProjectClose,
        json!({"expected_current":state["context"],"discard_unsaved":true}),
    )
    .unwrap();
    display.sync_state();

    assert!(
        !owner.exists(),
        "closing the project removes its owner file"
    );
    assert!(probe.try_lock().is_ok(), "the project lock is released");
}

#[test]
fn a_parked_refresh_on_the_same_slot_keeps_the_store() {
    let (_temp, host, project) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let core = host.handle();
    let (mut display, _updates, _gpu_results, _gpu_requests) =
        display_with_gpu_channels(core.clone());
    display.sync_state();
    display.preview_update = None;
    display.fallback_preview_package();
    let first_job = display.project_preview_job.as_ref().unwrap().0.clone();
    assert_eq!(
        wait_job(&core, json!({"job_id":first_job}))["state"],
        "succeeded"
    );
    display.poll_project_preview();
    let slot =
        super::state_sync::preview_slot_path(&project, Some(&_temp.path().join("project")), None)
            .unwrap();
    let store = super::preview_sweep::store_path_for_slot(&slot);
    assert!(std::fs::read_dir(&store).unwrap().count() > 0);

    // Two edits back to back: the second parks behind the first's job.
    for path in ["Materials/A", "Materials/B"] {
        let current = request(&core, Method::ProjectGetState, json!({})).unwrap();
        request(
            &core,
            Method::ProjectApply,
            json!({"project":current["context"]["project"],"edits":[
                {"kind":"create_folder","path":path}
            ]}),
        )
        .unwrap();
        display.sync_state();
    }
    let parked = display.project_preview_cleanup[0].job_id.clone();
    wait_job(&core, json!({"job_id":parked}));
    display.poll_cleanup();
    assert!(
        std::fs::read_dir(&store).unwrap().count() > 0,
        "the same activation's store survives a parked refresh"
    );
    let replacement = display.project_preview_job.as_ref().unwrap().0.clone();
    assert_eq!(
        wait_job(&core, json!({"job_id":replacement}))["state"],
        "succeeded"
    );
}

#[test]
fn reload_camera_is_written_for_its_target_then_discarded_after_preview_cancel_and_external_open() {
    let source = "WorldBegin\nAttributeBegin\nTranslate 0 0 0\nShape \"sphere\" \"float radius\" [1]\nAttributeEnd\nWorldEnd\n";
    let (temp, host, initial_project) = native_project(source);
    let core = host.handle();
    let source_path = temp.path().join("scene.pbrt");
    let (mut display, _updates) = bare_display(core.clone());
    display.last_project =
        request(&core, Method::AppGetState, json!({})).unwrap()["project"].clone();

    let mut original_camera = ViewerCamera::frame(None, 16. / 9.);
    original_camera.orbit(0.55, -0.18).unwrap();
    display.camera = original_camera;
    let initial_view = request(
        &core,
        Method::ProjectGetView,
        json!({"project":initial_project}),
    )
    .unwrap();
    request(
        &core,
        Method::ProjectSetCamera,
        json!({
            "project":initial_project,
            "expected_view_revision":initial_view["view_revision"],
            "camera":original_camera.to_protocol(),
        }),
    )
    .unwrap();

    display.handle_commands([Command::ReloadViewer(
        source_path.to_string_lossy().into_owned(),
    )]);
    let reload_id = display.preserve_camera.as_ref().unwrap().job_id.clone();
    wait_job(&core, json!({"job_id":reload_id}));
    display.poll_import_report();
    let reload_target =
        request(&core, Method::ProjectGetState, json!({})).unwrap()["context"]["project"].clone();
    let reload_owner = camera_preservation::ProjectOwner::from_ref(&reload_target).unwrap();
    let manifest_camera = ViewerCamera::frame(
        Some(&protocol::Bounds {
            min: [395., 53., 29.],
            max: [399., 57., 31.],
        }),
        16. / 9.,
    );
    assert!(display.choose_camera_for_preview(&reload_owner, manifest_camera));
    assert_eq!(display.camera.to_protocol(), original_camera.to_protocol());
    let reload_view = request(
        &core,
        Method::ProjectGetView,
        json!({"project":reload_target}),
    )
    .unwrap();
    request(
        &core,
        Method::ProjectSetCamera,
        json!({
            "project":reload_target,
            "expected_view_revision":reload_view["view_revision"],
            "camera":display.camera.to_protocol(),
        }),
    )
    .unwrap();
    let shared = request(
        &core,
        Method::ProjectGetView,
        json!({"project":reload_target}),
    )
    .unwrap();
    assert_eq!(
        shared["view"]["camera"]["eye"],
        json!(original_camera.to_protocol().eye)
    );

    // A successfully imported reload whose preview is cancelled must lose its
    // camera intent before the next, unrelated external project activation.
    display.last_project =
        request(&core, Method::AppGetState, json!({})).unwrap()["project"].clone();
    display.handle_commands([Command::ReloadViewer(
        source_path.to_string_lossy().into_owned(),
    )]);
    let second_reload = display.preserve_camera.as_ref().unwrap().job_id.clone();
    wait_job(&core, json!({"job_id":second_reload}));
    display.poll_import_report();
    let cancelled_target =
        request(&core, Method::ProjectGetState, json!({})).unwrap()["context"]["project"].clone();
    let cancelled_owner = camera_preservation::ProjectOwner::from_ref(&cancelled_target).unwrap();
    display.fail_camera_preview_for(&cancelled_owner);
    assert!(display.preserve_camera.is_none());

    let external_source = temp.path().join("external.pbrt");
    std::fs::write(&external_source, source).unwrap();
    let before_external = request(&core, Method::ProjectGetState, json!({})).unwrap();
    let external_job = request(
        &core,
        Method::ProjectImport,
        json!({
            "source_path":external_source,
            "expected_current":before_external["context"],
        }),
    )
    .unwrap();
    wait_job(&core, external_job.clone());
    display.last_project =
        request(&core, Method::AppGetState, json!({})).unwrap()["project"].clone();
    display.reconcile_camera_preservation();
    let external_project = display.last_project["context"]["project"].clone();
    let external_owner = camera_preservation::ProjectOwner::from_ref(&external_project).unwrap();
    assert!(!display.choose_camera_for_preview(&external_owner, manifest_camera));
    let external_view = request(
        &core,
        Method::ProjectGetView,
        json!({"project":external_project}),
    )
    .unwrap();
    request(
        &core,
        Method::ProjectSetCamera,
        json!({
            "project":external_project,
            "expected_view_revision":external_view["view_revision"],
            "camera":display.camera.to_protocol(),
        }),
    )
    .unwrap();
    let external_shared = request(
        &core,
        Method::ProjectGetView,
        json!({"project":external_project}),
    )
    .unwrap();
    assert_eq!(
        external_shared["view"]["camera"]["eye"],
        json!(manifest_camera.to_protocol().eye)
    );
}

fn native_project(source: &str) -> (tempfile::TempDir, app_core::CoreHost, Value) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("scene.pbrt");
    std::fs::write(&path, source).unwrap();
    let host = app_core::CoreHost::start(protocol::commands::Limits::default());
    let core = host.handle();
    let state = request(&core, Method::ProjectGetState, json!({})).unwrap();
    let job=request(&core,Method::ProjectImport,json!({"source_path":path,"destination":temp.path().join("project"),"expected_current":state["context"]})).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let state = request(&core, Method::JobGet, json!({"job_id":job["job_id"]})).unwrap();
        if state["state"] == "succeeded" {
            break;
        }
        assert_ne!(state["state"], "failed", "{state}");
        assert!(std::time::Instant::now() < deadline, "{state}");
        thread::sleep(Duration::from_millis(5));
    }
    let reference =
        request(&core, Method::ProjectGetState, json!({})).unwrap()["context"]["project"].clone();
    (temp, host, reference)
}

#[test]
fn external_project_switch_allows_create_inspector_edit_and_undo() {
    let (temp, host, original) = native_project(
        "LookAt 0 0 5 0 0 0 0 1 0\nCamera \"perspective\"\nWorldBegin\nShape \"sphere\"\nWorldEnd\n",
    );
    let core = host.handle();
    let (mut display, _updates) = bare_display(core.clone());
    display.sync_state();

    let state = request(&core, Method::ProjectGetState, json!({})).unwrap();
    request(
        &core,
        Method::ProjectClose,
        json!({"expected_current":state["context"],"discard_unsaved":true}),
    )
    .unwrap();
    let empty_state = request(&core, Method::ProjectGetState, json!({})).unwrap();
    let path = temp.path().join("switched-project");
    let started = request(
        &core,
        Method::ProjectCreate,
        json!({"path":path,"title":"Switched Project",
            "expected_current":empty_state["context"],"discard_unsaved":true}),
    )
    .unwrap();
    assert_eq!(wait_job(&core, started)["state"], "succeeded");
    display.sync_state();
    let switched = display.last_project["context"]["project"].clone();
    assert_ne!(switched["project_id"], original["project_id"]);
    let roots = project_roots(&core, &switched).unwrap();
    let scene_id = roots.iter().find(|node| node["object"] == "scene").unwrap()["node_id"].clone();

    let create = json!({"kind":"create_preset","preset":project::presets::SHAPE_SPHERE.id,
        "parent":scene_id,"after":null,"view":null});
    serde_json::from_value::<protocol::project::ProjectEdit>(create.clone())
        .expect("Create edit must match ProjectEdit");
    display.handle_commands([Command::Apply {
        project: switched.clone(),
        edits: vec![create],
        follow: Follow::Nothing,
        form: None,
    }]);
    let created_state = request(&core, Method::ProjectGetState, json!({})).unwrap();
    let created_ref = created_state["context"]["project"].clone();
    let scene_parent = Some(scene_id.as_str().unwrap().to_owned());
    let tree = project_nodes_page(&core, &created_ref, &scene_parent, 0, 1000).unwrap();
    fn find_sphere(nodes: &[Value]) -> Option<String> {
        for node in nodes {
            if node["label"] == "Sphere" && node["kind"] == "entity" {
                return node["node_id"].as_str().map(str::to_owned);
            }
            if let Some(id) = node["children"]
                .as_array()
                .and_then(|children| find_sphere(children))
            {
                return Some(id);
            }
        }
        None
    }
    let sphere = find_sphere(tree["nodes"].as_array().unwrap())
        .unwrap_or_else(|| panic!("Sphere was created: {tree}"));
    let rename = json!({"kind":"rename_node","node_id":sphere,"label":"Edited Sphere"});
    serde_json::from_value::<protocol::project::ProjectEdit>(rename.clone())
        .expect("Inspector edit must match ProjectEdit");
    display.handle_commands([Command::Apply {
        project: created_ref,
        edits: vec![rename],
        follow: Follow::Nothing,
        form: None,
    }]);
    let edited = request(&core, Method::ProjectGetState, json!({})).unwrap();
    let edited_ref = edited["context"]["project"].clone();
    let details = request(
        &core,
        Method::ProjectGetNode,
        json!({"project":edited_ref,"node_id":sphere}),
    )
    .unwrap();
    assert_eq!(details["label"], "Edited Sphere");

    request(&core, Method::ProjectUndo, json!({"project":edited_ref})).unwrap();
    let undone = request(&core, Method::ProjectGetState, json!({})).unwrap();
    let details = request(
        &core,
        Method::ProjectGetNode,
        json!({"project":undone["context"]["project"],"node_id":sphere}),
    )
    .unwrap();
    assert_eq!(details["label"], "Sphere");
}

fn wait_job(core: &app_core::CoreHandle, job: Value) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let state = request(core, Method::JobGet, json!({"job_id":job["job_id"]})).unwrap();
        if ["succeeded", "failed", "cancelled"]
            .contains(&state["state"].as_str().unwrap_or_default())
        {
            return state;
        }
        assert!(std::time::Instant::now() < deadline, "{state}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Walk one lazily loaded branch: roots, then children of `parent`.
fn expanded_children(
    core: &app_core::CoreHandle,
    reference: &Value,
    parent: Option<&str>,
) -> Value {
    match parent {
        None => json!(project_roots(core, reference).unwrap()),
        Some(parent) => {
            let page =
                project_nodes_page(core, reference, &Some(parent.to_owned()), 0, 1000).unwrap();
            page["nodes"].clone()
        }
    }
}

#[test]
fn inspector_loads_resource_parameters_across_pages() {
    let parameters = (0..40)
        .map(|n| format!(" \"float custom{n}\" [{n}]"))
        .collect::<String>();
    let (_temp, host, reference) = native_project(&format!(
        "WorldBegin\nMakeNamedMaterial \"wall\" \"string type\" \"diffuse\"{parameters}\nNamedMaterial \"wall\"\nShape \"sphere\"\n"
    ));
    let core = host.handle();
    // Resources are listed by Contents, folder by folder.
    let mut pending = vec![String::new()];
    let mut material = None;
    while let Some(folder) = pending.pop() {
        let page = project_contents_page(&core, &reference, &folder, 0, 256).unwrap();
        for entry in page["entries"].as_array().unwrap() {
            if entry["kind"] == "folder" {
                pending.push(entry["location"].as_str().unwrap().to_owned());
            } else if entry["resource_kind"] == "material" {
                material = Some(entry.clone());
            }
        }
    }
    let material = material.expect("the material is listed in Contents");
    assert_eq!(material["reference_count"], 1, "{material}");
    let details = project_item_details(&core, &reference, &material).unwrap();
    assert_eq!(details["parameter_target"]["kind"], "resource");
    assert_eq!(details["resource"]["implementation"], "diffuse");
    assert_eq!(
        details["parameters"]["parameters"]
            .as_array()
            .unwrap()
            .len(),
        40
    );
    assert!(details["parameters"]["next_offset"].is_null());
    // The page carries the table's rows for the typed fields.
    let schema = details["parameters"]["schema"].as_array().unwrap();
    assert!(schema.iter().any(|row| row["name"] == "reflectance"));
}

#[test]
fn contents_thumbnail_requests_are_async_single_flight_and_use_64px_previews() {
    let (_temp, host, reference) = native_project(
        "WorldBegin\nTexture \"thumb\" \"spectrum\" \"constant\" \"rgb value\" [0.2 0.5 0.8]\nMakeNamedMaterial \"wall\" \"string type\" [\"diffuse\"] \"texture reflectance\" [\"thumb\"]\nNamedMaterial \"wall\"\nShape \"sphere\"\n",
    );
    let core = host.handle();
    let mut pending = vec![String::new()];
    let mut resources = BTreeMap::new();
    while let Some(folder) = pending.pop() {
        let page = project_contents_page(&core, &reference, &folder, 0, 256).unwrap();
        for entry in page["entries"].as_array().unwrap() {
            if entry["kind"] == "folder" {
                pending.push(entry["location"].as_str().unwrap().to_owned());
            } else if entry["kind"] == "resource" {
                resources.insert(
                    entry["resource_kind"].as_str().unwrap().to_owned(),
                    entry["id"].as_str().unwrap().to_owned(),
                );
            }
        }
    }
    let texture = resources.get("texture").unwrap().clone();
    let material = resources.get("material").unwrap().clone();
    let (mut display, rx) = bare_display(core);
    display.sync_state();
    display.thumbnail_project = reference.clone();
    display.thumbnail_generation = 4;

    for (resource_id, kind) in [
        (texture, PreviewKind::Texture),
        (material, PreviewKind::Material),
    ] {
        {
            let mut mailbox = display.thumbnail_mailbox.lock().unwrap();
            mailbox.project = reference.clone();
            mailbox.generation = 4;
            mailbox.visible = vec![(resource_id.clone(), kind)];
        }
        display.thumbnail_candidates = VecDeque::from([(resource_id, kind)]);
        display.start_thumbnail();
        assert!(display.thumbnail_flight.is_some());
        let active_id = display.thumbnail_flight.as_ref().unwrap().id.clone();
        display
            .thumbnail_candidates
            .push_back(("queued-behind-active".into(), PreviewKind::Texture));
        display.start_thumbnail();
        assert_eq!(display.thumbnail_flight.as_ref().unwrap().id, active_id);
        assert!(
            display
                .thumbnail_flight
                .as_ref()
                .unwrap()
                .receiver
                .is_some()
        );
        assert!(display.thumbnail_flight.as_ref().unwrap().request_id.len() > 10);

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let update = loop {
            display.poll_thumbnail();
            let mut found = None;
            for update in rx.try_iter() {
                if let Update::Thumbnail {
                    project,
                    id: replied_id,
                    kind: replied_kind,
                    generation,
                    request_id,
                    result,
                } = update
                {
                    assert_eq!(project, reference);
                    assert_eq!(replied_id, display.thumbnail_flight.as_ref().unwrap().id);
                    assert_eq!(replied_kind, kind);
                    assert_eq!(generation, 4);
                    let (path, key) = result.unwrap();
                    assert!(!key.is_empty());
                    let dimensions = image::ImageReader::open(&path)
                        .unwrap()
                        .decode()
                        .unwrap()
                        .dimensions();
                    assert_eq!(
                        dimensions,
                        (64, 64),
                        "kind={kind:?} resource={replied_id} path={path}"
                    );
                    found = Some(request_id);
                    break;
                }
            }
            if let Some(request_id) = found {
                break request_id;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "thumbnail response timeout"
            );
            thread::sleep(Duration::from_millis(2));
        };
        assert!(
            display
                .thumbnail_flight
                .as_ref()
                .unwrap()
                .receiver
                .is_none()
        );
        display.handle_commands([Command::ThumbnailDone(update)]);
        assert!(display.thumbnail_flight.is_none());
    }
}

/// An image asset's thumbnail reply matches through `asset_id` — a
/// `resource_id` reply never lands, whatever its id string is.
#[test]
fn image_asset_thumbnail_replies_match_through_asset_id() {
    let (_temp, host, _reference) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, rx) = bare_display(host.handle());
    let project = json!({"project_id":"p","revision":"1","activation":"a"});
    let install = |display: &mut Display, receiver: mpsc::Receiver<protocol::Response>| {
        display.thumbnail_flight = Some(ThumbnailFlight {
            request_id: "req".into(),
            project: project.clone(),
            id: "asset-x".into(),
            kind: PreviewKind::ImageAsset,
            generation: 3,
            receiver: Some(receiver),
        });
    };

    let (reply, receiver) = mpsc::channel();
    install(&mut display, receiver);
    reply
        .send(protocol::Response::ok(
            "req",
            json!({"project":&project,"asset_id":"asset-x","path":"p.png","key":"k"}),
        ))
        .unwrap();
    display.poll_thumbnail();
    let update = rx
        .try_iter()
        .find_map(|update| match update {
            Update::Thumbnail {
                id, kind, result, ..
            } => Some((id, kind, result)),
            _ => None,
        })
        .expect("the matching reply must land its thumbnail update");
    assert_eq!(update.0, "asset-x");
    assert_eq!(update.1, PreviewKind::ImageAsset);
    let (path, key) = update
        .2
        .expect("a matched reply carries the cache identity");
    assert_eq!(path, "p.png");
    assert_eq!(key, "k");

    let (reply, receiver) = mpsc::channel();
    install(&mut display, receiver);
    reply
        .send(protocol::Response::ok(
            "req",
            json!({"project":&project,"resource_id":"asset-x","path":"p.png","key":"k"}),
        ))
        .unwrap();
    display.poll_thumbnail();
    let update = rx
        .try_iter()
        .find_map(|update| match update {
            Update::Thumbnail {
                id, kind, result, ..
            } => Some((id, kind, result)),
            _ => None,
        })
        .expect("the mismatched reply must answer its thumbnail update");
    assert_eq!(update.0, "asset-x");
    assert_eq!(update.1, PreviewKind::ImageAsset);
    assert_eq!(
        update.2.unwrap_err().code,
        protocol::ErrorCode::InvalidRequest
    );
}

/// The SpectrumData editor's backend reads the resource's whole
/// sample tables in one answer and the swatch colours per role — round
/// trip against a real core.
#[test]
fn spectrum_table_and_swatch_round_trip_through_the_backend() {
    let (_temp, host, project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let core = host.handle();
    // A SpectrumData resource with a non-flat curve, applied directly.
    let applied = core.request(protocol::Request {
        protocol: "2".into(),
        request_id: "spectrum-create".into(),
        method: Method::ProjectApply,
        params: json!({"project":project,"edits":[{"kind":"create_resource",
            "resource_kind":"spectrum_data","implementation":"piecewise","label":"Gold k",
            "folder":"Spectra","parameters":[
                {"name":"wavelengths","value_type":"float","color_space":null,
                 "values":{"kind":"floats","value":[400.,600.]}},
                {"name":"values","value_type":"float","color_space":null,
                 "values":{"kind":"floats","value":[1.,0.25]}}]}]}),
    });
    let resource = applied.result.expect("apply must succeed")["created"][0]["id"]
        .as_str()
        .expect("the created resource id")
        .to_owned();
    // The reference the apply moved to.
    let state = core.request(protocol::Request {
        protocol: "2".into(),
        request_id: "spectrum-state".into(),
        method: Method::ProjectGetState,
        params: json!({}),
    });
    let project = state.result.expect("state")["context"]["project"].clone();

    let (mut display, rx) = bare_display(host.handle());
    display.sync_state();
    display.handle_commands([
        Command::GetSpectrumTable {
            project: project.clone(),
            resource_id: resource.clone(),
        },
        Command::SpectrumSwatch {
            project: project.clone(),
            resource_id: resource.clone(),
            role: "illuminant".into(),
        },
        Command::SpectrumSwatch {
            project,
            resource_id: resource.clone(),
            role: "albedo".into(),
        },
    ]);
    let table = rx
        .try_iter()
        .find_map(|update| match update {
            Update::SpectrumTable { table, .. } => Some(table),
            _ => None,
        })
        .expect("the sample tables must answer")
        .expect("the table fetch must succeed");
    assert_eq!(table["wavelengths"], json!([400., 600.]));
    assert_eq!(table["values"], json!([1., 0.25]));
    assert_eq!(table["storage"], "floats");

    let pairs = [400., 1., 600., 0.25];
    let swatch = |role: &str| {
        rx.try_iter()
            .find_map(|update| match update {
                Update::SpectrumSwatch {
                    role: answered,
                    answer,
                    ..
                } => (answered == role).then_some(answer),
                _ => None,
            })
            .unwrap_or_else(|| panic!("the {role} swatch must answer"))
            .expect("the swatch must succeed")
    };
    let illuminant = swatch("illuminant");
    assert_eq!(
        illuminant["rgb"],
        json!(spectrum::pairs_rgb(&pairs, spectrum::Role::Illuminant).unwrap())
    );
    assert_eq!(illuminant["source"], "SpectrumData: Gold k");
    let albedo = swatch("albedo");
    assert_eq!(
        albedo["rgb"],
        json!(spectrum::pairs_rgb(&pairs, spectrum::Role::Albedo).unwrap())
    );
    assert_eq!(albedo["source"], "SpectrumData: Gold k");
    drop(host);
}

/// A parameter row's approximate colour — the Inspector's colour
/// box — round-trips against a real core: an rgb reflectance, a
/// SpectrumData reference and a light's blackbody all resolve, the
/// answer naming the source the box's tooltip shows. The command runs on
/// the display thread like every other queued read, so the GPUI render
/// that asks for it never waits for the wire.
#[test]
fn parameter_spectrum_colours_round_trip_through_the_backend() {
    let (_temp, host, reference) = native_project(
        "WorldBegin\nLightSource \"point\" \"blackbody I\" [6500]\nMakeNamedMaterial \"wall\" \"string type\" \"diffuse\" \"rgb reflectance\" [0.25 0.5 0.75]\nNamedMaterial \"wall\"\nShape \"sphere\"\n",
    );
    let core = host.handle();
    // A SpectrumData curve and a conductor material (applied over the
    // wire, through the real planner); k references the curve next.
    let applied = core.request(protocol::Request {
        protocol: "2".into(),
        request_id: "r2b-setup".into(),
        method: Method::ProjectApply,
        params: json!({"project":reference,"edits":[
            {"kind":"create_resource","resource_kind":"spectrum_data",
             "implementation":"piecewise","label":"Gold k","folder":"Spectra",
             "parameters":[
                 {"name":"wavelengths","value_type":"float","color_space":null,
                  "values":{"kind":"floats","value":[400.,600.]}},
                 {"name":"values","value_type":"float","color_space":null,
                  "values":{"kind":"floats","value":[1.,0.25]}}]},
            {"kind":"create_resource","resource_kind":"material","implementation":"conductor",
             "label":"Metal","folder":"Materials","parameters":[]}]}),
    });
    let created = applied.result.expect("the apply must succeed")["created"]
        .as_array()
        .cloned()
        .expect("the created ids");
    assert_eq!(created.len(), 2, "one id for each created resource");
    let spectrum_data = created[0]["id"].clone();
    let conductor = json!({"kind":"resource","id":created[1]["id"]});
    let state = request(&core, Method::ProjectGetState, json!({})).unwrap();
    let project = state["context"]["project"].clone();
    request(
        &core,
        Method::ProjectApply,
        json!({"project":project,"edits":[
            {"kind":"set_parameter",
             "target":conductor,
             "name":"k","value_type":"spectrum",
             "value":{"name":"k","value_type":"spectrum","color_space":null,
                      "values":{"kind":"resources","value":{"kind":"spectrum_data",
                                                           "ids":[spectrum_data]}}}}]}),
    )
    .unwrap();
    let state = request(&core, Method::ProjectGetState, json!({})).unwrap();
    let project = state["context"]["project"].clone();
    // The diffuse material from the scene, and the point light's node.
    let mut material = None;
    let mut pending = vec![String::new()];
    while let Some(folder) = pending.pop() {
        let page = project_contents_page(&core, &project, &folder, 0, 256).unwrap();
        for entry in page["entries"].as_array().unwrap() {
            if entry["kind"] == "folder" {
                pending.push(entry["location"].as_str().unwrap().to_owned());
            } else if entry["name"] == "wall" {
                material = Some(json!({"kind":"resource","id":entry["id"]}));
            }
        }
    }
    let material = material.expect("the wall material is listed in Contents");
    let mut light_node = None;
    let mut pending: Vec<Option<String>> = vec![None];
    while light_node.is_none()
        && let Some(parent) = pending.pop()
    {
        for node in expanded_children(&core, &project, parent.as_deref())
            .as_array()
            .cloned()
            .unwrap_or_default()
        {
            if node["object"] == "light" {
                light_node = Some(json!({"kind":"node","id":node["node_id"]}));
                break;
            }
            if let Some(node_id) = node["node_id"].as_str() {
                pending.push(Some(node_id.to_owned()));
            }
        }
    }
    let light_node = light_node.expect("the light is a scene node");

    let (mut display, rx) = bare_display(host.handle());
    display.sync_state();
    display.handle_commands([
        Command::ParameterSpectrumColour {
            project: project.clone(),
            target: material,
            parameter: "reflectance".into(),
            role: None,
        },
        Command::ParameterSpectrumColour {
            project: project.clone(),
            target: conductor.clone(),
            parameter: "k".into(),
            role: Some("chromaticity".into()),
        },
        Command::ParameterSpectrumColour {
            project,
            target: light_node,
            parameter: "I".into(),
            role: None,
        },
    ]);
    let answer = |parameter: &str| {
        rx.try_iter()
            .find_map(|update| match update {
                Update::ParameterSpectrumColour {
                    parameter: answered,
                    answer,
                    ..
                } => (answered == parameter).then_some(answer),
                _ => None,
            })
            .unwrap_or_else(|| panic!("the {parameter} colour must answer"))
            .expect("the colour must succeed")
    };
    // The rgb reflectance answers its channels, named for the tooltip.
    let rgb = answer("reflectance");
    assert_eq!(rgb["rgb"], json!([0.25, 0.5, 0.75]));
    assert_eq!(rgb["source"], "rgb 0.25 0.5 0.75");
    assert_eq!(rgb["role"], "albedo");
    // The SpectrumData reference answers through the curve — asks
    // for it by the chromaticity role, the curve's colour, magnitude-free
    // — and names the curve.
    let curve = answer("k");
    let pairs = [400., 1., 600., 0.25];
    assert_eq!(
        curve["rgb"],
        json!(spectrum::chromaticity(spectrum::Value::Pairs(&pairs)).unwrap())
    );
    assert_eq!(curve["source"], "SpectrumData: Gold k");
    assert_eq!(curve["role"], "chromaticity");
    // The light's blackbody answers the luminance-normalized colour of
    // its kelvin — the same one an rgb box and Lit would show.
    let blackbody = answer("I");
    for (got, want) in blackbody["rgb"]
        .as_array()
        .unwrap()
        .iter()
        .zip(spectrum::blackbody_rgb(6500.))
    {
        let (got, want) = (got.as_f64().unwrap(), want);
        assert!((got - want).abs() < 1e-9, "{blackbody}: {got} vs {want}");
    }
    assert_eq!(blackbody["source"], "blackbody 6500 K");
    assert_eq!(blackbody["role"], "illuminant");
    drop(host);
}

/// The edits the colour dialog builds — same-type updates and
/// cross-type tab switches — apply through a real core as one
/// transaction each, and one Undo step brings the previous value back.
#[test]
fn colour_dialog_edits_apply_and_undo_as_one_step() {
    let (_temp, host, reference) = native_project(
        "WorldBegin\nMakeNamedMaterial \"wall\" \"string type\" \"diffuse\" \"rgb reflectance\" [0.25 0.5 0.75]\nNamedMaterial \"wall\"\nShape \"sphere\"\n",
    );
    let core = host.handle();
    let mut material = None;
    let mut pending = vec![String::new()];
    while let Some(folder) = pending.pop() {
        let page = project_contents_page(&core, &reference, &folder, 0, 256).unwrap();
        for entry in page["entries"].as_array().unwrap() {
            if entry["kind"] == "folder" {
                pending.push(entry["location"].as_str().unwrap().to_owned());
            } else if entry["name"] == "wall" {
                material = Some(json!({"kind":"resource","id":entry["id"]}));
            }
        }
    }
    let material = material.expect("the wall material");
    // The row the dialog edits, built the way the Inspector builds it:
    // declared parameters plus the schema table.
    let details = project_item_details(&core, &reference, &material).unwrap();
    let row = crate::editor::parameter_rows::rows(&details["parameters"])
        .into_iter()
        .find(|row| row.name == "reflectance")
        .expect("the schema carries reflectance");
    assert_eq!(row.value_type, "rgb");
    let reference =
        request(&core, Method::ProjectGetState, json!({})).unwrap()["context"]["project"].clone();

    // A same-type edit.
    let edits = crate::editor::parameter_rows::colour_edits(
        &material,
        &row,
        "rgb",
        json!({"kind":"floats","value":[0.5, 0.25, 0.]}),
    );
    for edit in &edits {
        serde_json::from_value::<protocol::project::ProjectEdit>(edit.clone())
            .unwrap_or_else(|error| panic!("{error}: {edit}"));
    }
    request(
        &core,
        Method::ProjectApply,
        json!({"project":reference,"edits":edits}),
    )
    .unwrap();

    // The tab switch to blackbody replaces the declaration in one
    // transaction.
    let reference =
        request(&core, Method::ProjectGetState, json!({})).unwrap()["context"]["project"].clone();
    let row = {
        let details = project_item_details(&core, &reference, &material).unwrap();
        crate::editor::parameter_rows::rows(&details["parameters"])
            .into_iter()
            .find(|row| row.name == "reflectance")
            .unwrap()
    };
    let edits = crate::editor::parameter_rows::tab_default_edits(
        &material,
        &row,
        crate::editor::parameter_rows::SpectrumTab::Blackbody,
        &json!({}),
        &[],
    );
    assert_eq!(edits.len(), 2, "the removal and the declaration: {edits:?}");
    request(
        &core,
        Method::ProjectApply,
        json!({"project":reference,"edits":edits}),
    )
    .unwrap();

    let reference =
        request(&core, Method::ProjectGetState, json!({})).unwrap()["context"]["project"].clone();
    let parameters = request(
        &core,
        Method::ProjectGetParameters,
        json!({"project":reference,"target":material,"offset":0,"limit":32}),
    )
    .unwrap();
    let blackbody = parameters["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|parameter| parameter["name"] == "reflectance")
        .unwrap();
    assert_eq!(blackbody["value_type"], "blackbody", "{blackbody}");
    assert_eq!(
        blackbody["values"]["value"],
        json!([{"kind":"finite","value":6500.0}])
    );

    // One Undo step returns the rgb triple the switch replaced.
    request(&core, Method::ProjectUndo, json!({"project":reference})).unwrap();
    let reference =
        request(&core, Method::ProjectGetState, json!({})).unwrap()["context"]["project"].clone();
    let parameters = request(
        &core,
        Method::ProjectGetParameters,
        json!({"project":reference,"target":material,"offset":0,"limit":32}),
    )
    .unwrap();
    let restored = parameters["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|parameter| parameter["name"] == "reflectance")
        .unwrap();
    assert_eq!(restored["value_type"], "rgb", "{restored}");
    assert_eq!(
        restored["values"]["value"],
        json!([
            {"kind":"finite","value":0.5},
            {"kind":"finite","value":0.25},
            {"kind":"finite","value":0.0}
        ]),
        "the same-type edit's value, one step further back is the scene's triple"
    );
    drop(host);
}

/// A SpectrumData resource's Inspector page lists its two sample
/// tables as known rows (the schema table behind `piecewise`), so the
/// page stops claiming "not in this implementation's parameter table"
/// — the wire serves the table and the desktop attaches it.
#[test]
fn the_spectrum_data_inspector_page_knows_its_sample_tables() {
    let (_temp, host, reference) = native_project("WorldBegin\nShape \"sphere\"\n");
    let core = host.handle();
    // The wire answer for the new directive.
    let schema = request(
        &core,
        Method::ProjectGetParameterSchema,
        json!({"directive":"SpectrumData","implementation":"piecewise"}),
    )
    .unwrap();
    let names = schema["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|spec| spec["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(names, ["wavelengths", "values"]);
    // A created curve's Inspector details carry the rows the typed
    // fields build from.
    let applied = core.request(protocol::Request {
        protocol: "2".into(),
        request_id: "r2b-spectrum".into(),
        method: Method::ProjectApply,
        params: json!({"project":reference,"edits":[{"kind":"create_resource",
            "resource_kind":"spectrum_data","implementation":"piecewise",
            "label":"Gold k","folder":"Spectra","parameters":[
                {"name":"wavelengths","value_type":"float","color_space":null,
                 "values":{"kind":"floats","value":[400.,600.]}},
                {"name":"values","value_type":"float","color_space":null,
                 "values":{"kind":"floats","value":[1.,0.25]}}]}]}),
    });
    let id = applied.result.unwrap()["created"][0]["id"].clone();
    let state = request(&core, Method::ProjectGetState, json!({})).unwrap();
    let project = state["context"]["project"].clone();
    let details = project_item_details(
        &core,
        &project,
        &json!({"kind":"resource","resource_kind":"spectrum_data","id":id}),
    )
    .unwrap();
    let rows = crate::editor::parameter_rows::rows(&details["parameters"]);
    assert_eq!(
        rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
        ["wavelengths", "values"]
    );
    for row in &rows {
        assert!(row.known, "no amber note: {row:?}");
        assert!(row.declared);
        assert_eq!(row.value_type, "float");
        assert!(matches!(
            row.field,
            crate::editor::parameter_rows::Field::Json
        ));
    }
    drop(host);
}

#[test]
fn editor_open_result_carries_project_and_request_identity() {
    let (_temp, host, project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, rx) = bare_display(host.handle());
    display.sync_state();
    let entry = json!({"kind":"resource","resource_kind":"material","id":"mat-a"});
    display.handle_commands([Command::OpenEditor {
        project: project.clone(),
        entry: entry.clone(),
        request_id: 73,
    }]);
    assert!(rx.try_iter().any(|update| matches!(update,
        Update::EditorReady { project: reply_project, request_id: 73, entry: reply_entry, path: Ok(None) }
            if reply_project == project && reply_entry == entry
    )));
}

#[test]
fn queued_contents_thumbnail_that_left_visibility_is_cancelled_before_core_submit() {
    let (_temp, host, reference) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, rx) = bare_display(host.handle());
    display.sync_state();
    display.thumbnail_project = reference.clone();
    display.thumbnail_generation = 8;
    display.thumbnail_candidates = VecDeque::from([("queued-A".into(), PreviewKind::Texture)]);
    {
        let mut mailbox = display.thumbnail_mailbox.lock().unwrap();
        mailbox.project = reference;
        mailbox.generation = 8;
        mailbox.visible = vec![("visible-B".into(), PreviewKind::Material)];
    }

    display.start_thumbnail();
    let (request_id, result) = rx
        .try_iter()
        .find_map(|update| match update {
            Update::Thumbnail {
                request_id, result, ..
            } => Some((request_id, result)),
            _ => None,
        })
        .expect("stale visibility must produce a terminal completion");
    assert_eq!(result.unwrap_err().code, protocol::ErrorCode::Cancelled);
    assert!(
        display
            .thumbnail_flight
            .as_ref()
            .unwrap()
            .receiver
            .is_none(),
        "Core must not receive A"
    );
    assert_eq!(
        display.thumbnail_mailbox.lock().unwrap().visible,
        vec![("visible-B".into(), PreviewKind::Material)]
    );
    display.handle_commands([Command::ThumbnailDone(request_id)]);
    assert!(
        display.thumbnail_flight.is_none(),
        "terminal ACK releases the one-slot gate"
    );
}

#[test]
fn stale_contents_thumbnail_candidate_sends_completion_and_releases_the_slot() {
    let (_temp, host, reference) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, rx) = bare_display(host.handle());
    display.sync_state();
    assert_eq!(display.last_project["context"]["project"], reference);
    let mut stale = reference.clone();
    stale["revision"] = json!("stale-revision");
    display.thumbnail_project = stale.clone();
    display.thumbnail_generation = 12;
    display.thumbnail_candidates =
        VecDeque::from([("stale-resource".into(), PreviewKind::Texture)]);

    display.start_thumbnail();

    let update = rx
        .try_iter()
        .find_map(|update| match update {
            Update::Thumbnail {
                project,
                id,
                kind,
                generation,
                request_id,
                result,
            } => Some((project, id, kind, generation, request_id, result)),
            _ => None,
        })
        .expect("stale candidates must receive a completion update");
    assert_eq!(update.0, stale);
    assert_eq!(update.1, "stale-resource");
    assert_eq!(update.2, PreviewKind::Texture);
    assert_eq!(update.3, 12);
    assert_eq!(
        update.5.unwrap_err().code,
        protocol::ErrorCode::StaleProject
    );
    assert!(display.thumbnail_flight.is_some());
    assert!(
        display
            .thumbnail_flight
            .as_ref()
            .unwrap()
            .receiver
            .is_none()
    );

    display.handle_commands([Command::ThumbnailDone(update.4)]);
    assert!(display.thumbnail_flight.is_none());
}

/// One preview reply, drained from the update stream (other update kinds
/// from the state sync may interleave).
fn take_preview_update(
    rx: &mpsc::Receiver<Update>,
) -> (
    Value,
    String,
    Result<(String, String), protocol::ErrorPayload>,
) {
    rx.try_iter()
        .find_map(|update| match update {
            Update::Preview {
                project,
                id,
                result,
            } => Some((project, id, result)),
            _ => None,
        })
        .expect("the preview flight must answer its Update stream")
}

/// Give the display a preview flight whose reply channel the test owns.
fn install_preview_flight(
    display: &mut Display,
    project: Value,
    request_id: &str,
    id: &str,
    receiver: mpsc::Receiver<protocol::Response>,
) {
    display.preview_flight = Some(PreviewFlight {
        request_id: request_id.to_owned(),
        project,
        id: id.to_owned(),
        kind: PreviewKind::Texture,
        receiver: Some(receiver),
    });
}

/// The Inspector/node-editor preview path. `Command::Preview`
/// used to call blocking `request` on the display thread; now the handler
/// only queues (nothing in flight yet), the display loop submits one
/// request at a time and polls the reply, and the reply's Update clears
/// the slot without any ack.
#[test]
fn inspector_previews_queue_without_blocking_and_flow_back_at_128px() {
    let (_temp, host, reference) = native_project(
        "WorldBegin\nTexture \"preview\" \"spectrum\" \"constant\" \"rgb value\" [0.2 0.5 0.8]\nMakeNamedMaterial \"wall\" \"string type\" [\"diffuse\"] \"texture reflectance\" [\"preview\"]\nNamedMaterial \"wall\"\nShape \"sphere\"\n",
    );
    let core = host.handle();
    let mut pending = vec![String::new()];
    let mut texture = None;
    while let Some(folder) = pending.pop() {
        let page = project_contents_page(&core, &reference, &folder, 0, 256).unwrap();
        for entry in page["entries"].as_array().unwrap() {
            if entry["kind"] == "folder" {
                pending.push(entry["location"].as_str().unwrap().to_owned());
            } else if entry["resource_kind"] == "texture" {
                texture = Some(entry["id"].as_str().unwrap().to_owned());
            }
        }
    }
    let texture = texture.expect("the texture is listed in Contents");
    let (mut display, rx) = bare_display(core);
    display.sync_state();

    // Handling only queues: core is not called from the command handler.
    display.handle_commands([Command::Preview {
        project: reference.clone(),
        id: texture.clone(),
        kind: PreviewKind::Texture,
    }]);
    assert_eq!(display.preview_queue.len(), 1);
    assert!(
        display.preview_flight.is_none(),
        "the handler must not submit synchronously"
    );

    // The display loop's start/poll pair submits one at a time.
    display.start_preview();
    let active = display.preview_flight.as_ref();
    assert_eq!(
        active.map(|flight| flight.id.as_str()),
        Some(texture.as_str())
    );
    assert!(active.is_some_and(|flight| flight.receiver.is_some()));
    display.start_preview();
    assert_eq!(
        display
            .preview_flight
            .as_ref()
            .map(|flight| flight.id.as_str()),
        Some(texture.as_str()),
        "a busy flight is never displaced"
    );
    // Asking again for the request in flight queues nothing: its reply
    // answers both.
    display.handle_commands([Command::Preview {
        project: reference.clone(),
        id: texture.clone(),
        kind: PreviewKind::Texture,
    }]);
    assert!(
        display.preview_queue.is_empty(),
        "the in-flight request already answers it"
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    let update = loop {
        display.poll_preview();
        if let Ok(update) = rx.try_recv()
            && let Update::Preview { .. } = update
        {
            break update;
        }
        assert!(Instant::now() < deadline, "preview response timeout");
        thread::sleep(Duration::from_millis(2));
    };
    let Update::Preview {
        project,
        id,
        result,
    } = update
    else {
        unreachable!("already matched");
    };
    assert_eq!(project, reference);
    assert_eq!(id, texture);
    let (path, _key) = result.unwrap();
    let dimensions = image::ImageReader::open(&path)
        .unwrap()
        .decode()
        .unwrap()
        .dimensions();
    assert_eq!(dimensions, (128, 128), "path={path}");
    assert!(
        display.preview_flight.is_none(),
        "the Update that carries the reply clears the slot (no ack)"
    );
}

/// The queue deduplicates within a project, drops other-project
/// entries without answering them, and answers Busy over the cap.
#[test]
fn preview_queue_deduplicates_drops_other_projects_and_answers_busy_over_cap() {
    let (_temp, host, _reference) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, rx) = bare_display(host.handle());
    let first = json!({"project_id":"p","revision":"1","activation":"a"});
    display.handle_commands([
        Command::Preview {
            project: first.clone(),
            id: "a".into(),
            kind: PreviewKind::Texture,
        },
        Command::Preview {
            project: first.clone(),
            id: "a".into(),
            kind: PreviewKind::Texture,
        },
        Command::Preview {
            project: first.clone(),
            id: "a".into(),
            kind: PreviewKind::Material,
        },
        Command::Preview {
            project: first.clone(),
            id: "b".into(),
            kind: PreviewKind::Material,
        },
    ]);
    assert_eq!(
        display.preview_queue,
        VecDeque::from([
            (first.clone(), "a".into(), PreviewKind::Texture),
            (first.clone(), "a".into(), PreviewKind::Material),
            (first.clone(), "b".into(), PreviewKind::Material),
        ]),
        "duplicates of the same id and kind are skipped; kind is part of the identity"
    );

    // A different project's request empties the old revision's queue
    // without answering: the window asks again at its own revision.
    let second = json!({"project_id":"p","revision":"2","activation":"a"});
    display.handle_commands([Command::Preview {
        project: second.clone(),
        id: "z".into(),
        kind: PreviewKind::Texture,
    }]);
    assert_eq!(
        display.preview_queue,
        VecDeque::from([(second.clone(), "z".into(), PreviewKind::Texture)])
    );
    assert!(rx.try_recv().is_err(), "dropped requests owe no update");

    // Filling to the cap keeps 64; one more answers the oldest with Busy.
    for index in 0..63 {
        display.handle_commands([Command::Preview {
            project: second.clone(),
            id: format!("c{index}"),
            kind: PreviewKind::Texture,
        }]);
    }
    assert_eq!(display.preview_queue.len(), 64);
    display.handle_commands([Command::Preview {
        project: second.clone(),
        id: "overflow".into(),
        kind: PreviewKind::Texture,
    }]);
    assert_eq!(display.preview_queue.len(), 64);
    let (project, id, result) = take_preview_update(&rx);
    assert_eq!(project, second);
    assert_eq!(id, "z", "overflow answers the oldest queued request");
    assert_eq!(result.unwrap_err().code, protocol::ErrorCode::Busy);

    // A duplicate of an already-queued id is a no-op even at the cap.
    display.handle_commands([Command::Preview {
        project: second,
        id: "overflow".into(),
        kind: PreviewKind::Texture,
    }]);
    assert_eq!(display.preview_queue.len(), 64);
    assert!(rx.try_recv().is_err());
}

/// Queued requests whose project the display thread has moved
/// past answer StaleProject instead of being submitted.
#[test]
fn stale_preview_candidates_answer_themselves_and_free_the_queue() {
    let (_temp, host, reference) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, rx) = bare_display(host.handle());
    display.sync_state();
    assert_eq!(display.last_project["context"]["project"], reference);
    let mut stale = reference.clone();
    stale["revision"] = json!("stale");
    display.handle_commands([
        Command::Preview {
            project: stale.clone(),
            id: "s1".into(),
            kind: PreviewKind::Texture,
        },
        Command::Preview {
            project: stale.clone(),
            id: "s2".into(),
            kind: PreviewKind::Material,
        },
    ]);
    display.start_preview();
    let mut replies = Vec::new();
    for update in rx.try_iter() {
        if let Update::Preview {
            project,
            id,
            result,
        } = update
        {
            replies.push((project, id, result));
        }
    }
    assert_eq!(replies.len(), 2, "every stale request answers");
    for (project, _, result) in &replies {
        assert_eq!(*project, stale);
        assert_eq!(
            result.as_ref().unwrap_err().code,
            protocol::ErrorCode::StaleProject
        );
    }
    let ids: Vec<_> = replies.iter().map(|(_, id, _)| id.clone()).collect();
    assert_eq!(ids, ["s1", "s2"]);
    assert!(display.preview_queue.is_empty(), "the queue drains itself");
    assert!(display.preview_flight.is_none());
}

/// `poll_preview` only lands a reply that answers its own
/// request, passes Busy through, and turns a dead channel into IoError —
/// each while clearing the flight, since no ack is owed.
#[test]
fn preview_poll_passes_busy_through_and_rejects_mismatched_and_dead_replies() {
    let (_temp, host, _reference) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, rx) = bare_display(host.handle());
    let project = json!({"project_id":"p","revision":"1","activation":"a"});

    // A reply answering another request is a mismatch, not a result.
    let (reply, receiver) = mpsc::channel();
    install_preview_flight(&mut display, project.clone(), "req", "tex", receiver);
    reply
        .send(protocol::Response::ok(
            "other-request",
            json!({"project":&project,"resource_id":"tex","path":"p.png","key":"k"}),
        ))
        .unwrap();
    display.poll_preview();
    let (project_1, id, result) = take_preview_update(&rx);
    assert_eq!(project_1, project);
    assert_eq!(id, "tex");
    assert_eq!(
        result.unwrap_err().code,
        protocol::ErrorCode::InvalidRequest
    );
    assert!(display.preview_flight.is_none());

    // A reply for another project or another id never lands either.
    let (reply, receiver) = mpsc::channel();
    install_preview_flight(&mut display, project.clone(), "req", "tex", receiver);
    reply
        .send(protocol::Response::ok(
            "req",
            json!({"project":json!({"project_id":"other"}),"resource_id":"tex","path":"p.png","key":"k"}),
        ))
        .unwrap();
    display.poll_preview();
    assert_eq!(
        take_preview_update(&rx).2.unwrap_err().code,
        protocol::ErrorCode::InvalidRequest
    );
    let (reply, receiver) = mpsc::channel();
    install_preview_flight(&mut display, project.clone(), "req", "tex", receiver);
    reply
        .send(protocol::Response::ok(
            "req",
            json!({"project":&project,"resource_id":"another","path":"p.png","key":"k"}),
        ))
        .unwrap();
    display.poll_preview();
    assert_eq!(
        take_preview_update(&rx).2.unwrap_err().code,
        protocol::ErrorCode::InvalidRequest
    );
    // A reply with an empty cache path or key is not a usable result.
    let (reply, receiver) = mpsc::channel();
    install_preview_flight(&mut display, project.clone(), "req", "tex", receiver);
    reply
        .send(protocol::Response::ok(
            "req",
            json!({"project":&project,"resource_id":"tex","path":"","key":"k"}),
        ))
        .unwrap();
    display.poll_preview();
    assert_eq!(
        take_preview_update(&rx).2.unwrap_err().code,
        protocol::ErrorCode::InvalidRequest
    );

    // A Busy reply passes through untouched.
    let (reply, receiver) = mpsc::channel();
    install_preview_flight(&mut display, project.clone(), "req", "tex", receiver);
    reply
        .send(protocol::Response::err(
            "req",
            protocol::ErrorPayload::new(protocol::ErrorCode::Busy, "both preview workers are busy"),
        ))
        .unwrap();
    display.poll_preview();
    let error = take_preview_update(&rx).2.unwrap_err();
    assert_eq!(error.code, protocol::ErrorCode::Busy);
    assert_eq!(error.message, "both preview workers are busy");
    assert!(display.preview_flight.is_none());

    // An empty reply is refused.
    let (reply, receiver) = mpsc::channel();
    install_preview_flight(&mut display, project.clone(), "req", "tex", receiver);
    reply
        .send(protocol::Response {
            protocol: protocol::PROTOCOL_VERSION.into(),
            request_id: "req".into(),
            result: None,
            error: None,
        })
        .unwrap();
    display.poll_preview();
    assert_eq!(
        take_preview_update(&rx).2.unwrap_err().code,
        protocol::ErrorCode::InvalidRequest
    );

    // A core that stopped answering turns into IoError for its request.
    let (reply, receiver) = mpsc::channel::<protocol::Response>();
    drop(reply);
    install_preview_flight(&mut display, project, "req", "tex", receiver);
    display.poll_preview();
    assert_eq!(
        take_preview_update(&rx).2.unwrap_err().code,
        protocol::ErrorCode::IoError
    );
    assert!(display.preview_flight.is_none());
}

#[test]
fn scene_graph_roots_start_at_the_scene_with_camera_and_world_contents() {
    let (_temp, host, reference) = native_project(
        "LookAt 0 0 5 0 0 0 0 1 0\nCamera \"perspective\"\nWorldBegin\nAttributeBegin\nTranslate 1 0 0\nShape \"sphere\"\nAttributeEnd\n",
    );
    let core = host.handle();
    let roots = expanded_children(&core, &reference, None);
    let roots = roots.as_array().unwrap();
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0]["object"], "scene");
    let children = expanded_children(&core, &reference, roots[0]["node_id"].as_str());
    let objects = children
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["object"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(objects, ["camera", "group"]);
    // World is hidden as a row. State operations are not rows; the group
    // contains just the shape.
    let group = expanded_children(&core, &reference, children[1]["node_id"].as_str());
    assert_eq!(group[0]["object"], "shape");
    let tree = crate::project_preview::tree_node(&group[0]);
    assert_eq!(tree["components"][0], "transform");
}

#[test]
fn camera_rows_list_and_expand_their_attached_groups() {
    // The light group whose transform enters at the camera is
    // attached to the Camera row, and expanding the camera pages it in like
    // any branch — while the Scene root lists only the camera and free
    // content. Dropping onto the row is gated by node_edits, unit-tested
    // next to the move rules.
    let (_temp, host, reference) = native_project(
        "LookAt 0 0 5 0 0 0 0 1 0\nCamera \"perspective\"\nWorldBegin\n\
         AttributeBegin\nCoordSysTransform \"camera\"\nLightSource \"point\" \"rgb I\" [10 10 10]\n\
         AttributeEnd\nShape \"sphere\"\n",
    );
    let core = host.handle();
    let roots = expanded_children(&core, &reference, None);
    let scene = roots.as_array().unwrap()[0]["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let children = expanded_children(&core, &reference, Some(&scene));
    let rows = children.as_array().unwrap();
    let objects = rows
        .iter()
        .map(|node| node["object"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(objects, ["camera", "shape"], "{children}");
    let camera = &rows[0];
    assert_eq!(camera["child_count"], 1, "the attached light group");

    let attached = expanded_children(&core, &reference, camera["node_id"].as_str());
    let groups = attached.as_array().unwrap();
    assert_eq!(groups.len(), 1, "{attached}");
    assert_eq!(groups[0]["object"], "group");
    let lights = expanded_children(&core, &reference, groups[0]["node_id"].as_str());
    assert_eq!(lights.as_array().unwrap()[0]["object"], "light");
}

#[test]
fn project_search_returns_hits_with_the_lazy_reveal_path() {
    let (_temp, host, reference) =
        native_project("WorldBegin\nTranslate 1 0 0\nShape \"sphere\"\nShape \"disk\"\n");
    let core = host.handle();
    let page = project_search(&core, &reference, "sHaPe", 0, 64).unwrap();
    assert_eq!(page["total"], 2, "{page}");
    let hits = page["nodes"].as_array().unwrap();
    assert_eq!(hits.len(), 2);
    for hit in hits {
        assert_eq!(hit["kind"], "entity", "{hit}");
        assert_eq!(
            hit["path"].as_array().unwrap().len(),
            2,
            "the import wraps world-direct transforms, so the wrapper and the Scene root are the visible ancestors: {hit}"
        );
    }
    // The same helper answers empty searches with no next page.
    assert!(project_search(&core, &reference, "brick", 0, 64).unwrap()["next_offset"].is_null());

    // Offset paging reaches the remaining hit without repeating the first.
    let first = project_search(&core, &reference, "shape", 0, 1).unwrap();
    assert_eq!(first["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(first["next_offset"], 1);
    let second = project_search(&core, &reference, "shape", 1, 1).unwrap();
    assert_eq!(second["nodes"].as_array().unwrap().len(), 1);
    assert!(second["next_offset"].is_null());
    assert_ne!(
        first["nodes"][0]["node_id"], second["nodes"][0]["node_id"],
        "pages must not repeat a hit"
    );
}

/// GPUI paints BGRA, whichever renderer drew the frame.
#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn red_shapes_are_red_in_lit_and_path_trace() {
    let (_temp, host, reference) = native_project(
        "LookAt 0 0 5 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" 10\nWorldBegin\n\
         LightSource \"infinite\"\nMaterial \"diffuse\" \"rgb reflectance\" [0.8 0.1 0.1]\n\
         Shape \"sphere\"\n",
    );
    let core = host.handle();
    let scene = request(&core, Method::ProjectGetState, json!({})).unwrap()["active_scene"].clone();
    let key = project_preview_key(&reference, &scene);
    let backend = Backend::start(core, None);
    for mode in [DisplayMode::Lit, DisplayMode::PathTrace] {
        backend.commands.send(Command::Mode(mode)).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let traced = mode == DisplayMode::PathTrace;
        let shown = loop {
            assert!(std::time::Instant::now() < deadline, "no {mode:?} frame");
            match backend.take_frame(&key) {
                Some(update) if update.samples.is_some() == traced => break update.frame,
                _ => thread::sleep(Duration::from_millis(10)),
            }
        };
        let sum = |channel: usize| -> u64 {
            let pixels = shown.rgba.as_chunks::<4>().0.iter().zip(&shown.pick_ids);
            let shape = pixels.filter(|(_, pick)| **pick != 0);
            shape.map(|(pixel, _)| u64::from(pixel[channel])).sum()
        };
        assert!(sum(2) > 2 * sum(0), "{mode:?}: {} {}", sum(2), sum(0));
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter with ray query"]
fn the_denoiser_is_switched_without_losing_samples() {
    let (_temp, host, reference) = native_project(
        "LookAt 0 0 5 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" 30\nWorldBegin\n\
         LightSource \"infinite\"\nMaterial \"diffuse\" \"rgb reflectance\" [0.8 0.8 0.8]\n\
         Shape \"sphere\"\nTranslate 0 -1 0 Scale 1 .1 1 Shape \"sphere\" \"float radius\" 3\n",
    );
    let core = host.handle();
    let scene = request(&core, Method::ProjectGetState, json!({})).unwrap()["active_scene"].clone();
    let key = project_preview_key(&reference, &scene);
    let backend = Backend::start(core, None);
    backend
        .commands
        .send(Command::Mode(DisplayMode::PathTrace))
        .unwrap();
    // The next frame with fewer than all samples, so that they go on.
    let next = |least: u32| {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            assert!(std::time::Instant::now() < deadline, "no frame");
            if let Some(update) = backend.take_frame(&key) {
                backend.frame_painted(update.id);
                if update.samples.is_some_and(|samples| samples >= least) {
                    return update;
                }
            }
            thread::sleep(Duration::from_millis(2));
        }
    };
    // How much neighboring pixels of a shape differ.
    let noise = |update: &FrameUpdate| {
        let (pixels, picks) = (update.frame.rgba.as_chunks::<4>().0, &update.frame.pick_ids);
        let pairs = pixels.windows(2).zip(picks.windows(2));
        let inside = pairs.filter(|(_, pick)| pick[0] != 0 && pick[0] == pick[1]);
        inside
            .map(|(p, _)| u64::from(p[0][1].abs_diff(p[1][1])))
            .sum::<u64>()
    };
    // The denoiser waits until the view has been still for a moment.
    let first = next(1);
    let clean = loop {
        let update = next(2);
        // All samples together have a fortieth of the noise of one.
        if 100 * noise(&update) < noise(&first) {
            break update;
        }
    };
    backend.commands.send(Command::Denoise(false)).unwrap();
    let before = clean.samples.unwrap();
    let raw = loop {
        let update = next(before);
        if noise(&update) > 2 * noise(&clean) {
            break update;
        }
    };
    backend.commands.send(Command::Denoise(true)).unwrap();
    let samples = raw.samples.unwrap();
    while 2 * noise(&next(samples)) > noise(&raw) {}
}

#[test]
#[ignore = "requires a GPU adapter"]
fn native_viewport_picks_nodes_rejects_old_frames_and_preserves_selection_after_edit() {
    fn frame(backend: &Backend, key: &str) -> FrameUpdate {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(frame) = backend.take_frame(key) {
                return frame;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "viewport did not publish {key}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
    let (_temp, host, reference) = native_project(
        "LookAt 0 0 5 0 0 0 0 1 0\nCamera \"perspective\"\nWorldBegin\nAttributeBegin\nMaterial \"diffuse\"\nTranslate 0 0 0\nShape \"sphere\"\nAttributeEnd\n",
    );
    let core = host.handle();
    // The scene's frames are keyed by the serialized [project, active_scene]
    // pair; take_frame matches it exactly.
    let active_scene =
        request(&core, Method::ProjectGetState, json!({})).unwrap()["active_scene"].clone();
    let frame_key = |project: &Value| project_preview_key(project, &active_scene);
    let roots = expanded_children(&core, &reference, None);
    let world = roots.as_array().unwrap().last().unwrap()["node_id"].clone();
    let nodes = expanded_children(&core, &reference, world.as_str());
    // The camera entity lists under the scene ahead of the world's group
    // wrapper, so the holder of the shape and its states is the scope.
    let attribute = nodes
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["kind"] == "scope")
        .unwrap()["node_id"]
        .clone();
    // The flattened scene-graph view hides the wrapper's state directives,
    // so ask the directives listing directly for the Translate state.
    let directives = request(
        &core,
        Method::ProjectListNodes,
        json!({"project":reference,"parent":attribute,"offset":0,"limit":1000}),
    )
    .unwrap()["nodes"]
        .clone();
    let transform = directives
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["label"] == "Translate")
        .unwrap()["node_id"]
        .clone();
    let shape = directives
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["kind"] == "entity")
        .unwrap()["node_id"]
        .clone();
    let backend = Backend::start(core.clone(), None);
    let first = frame(&backend, &frame_key(&reference));
    while backend.updates.try_recv().is_ok() {}
    let pixel = first.frame.pick_ids.iter().position(|id| *id != 0).unwrap();
    let xy = [
        (pixel as u32 % first.frame.width) as f64 / first.frame.width as f64
            + 0.5 / first.frame.width as f64,
        (pixel as u32 / first.frame.width) as f64 / first.frame.height as f64
            + 0.5 / first.frame.height as f64,
    ];
    // The frame arrives over the GPU worker's round trip, so the pick is
    // re-sent until the coordinator's inspector confirms the selection.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        backend
            .commands
            .send(Command::Pick {
                frame_id: first.id,
                xy,
            })
            .unwrap();
        if let Ok(Update::ProjectInspector(details)) =
            backend.updates.recv_timeout(Duration::from_millis(100))
        {
            assert_eq!(details["node"]["node_id"], shape);
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "pick did not select a native shape"
        );
    }
    request(&core,Method::ProjectApply,json!({"project":reference,"edits":[{"kind":"set_transform","node_id":transform,"value":{"kind":"translate","value":[1,0,0]}}]})).unwrap();
    backend
        .commands
        .send(Command::Pick {
            frame_id: first.id,
            xy: [0., 0.],
        })
        .unwrap();
    let current =
        request(&core, Method::ProjectGetState, json!({})).unwrap()["context"]["project"].clone();
    let second = frame(&backend, &frame_key(&current));
    assert!(second.id > first.id);
    let mut refreshed = false;
    while let Ok(update) = backend.updates.try_recv() {
        if let Update::ProjectInspector(details) = update {
            assert_eq!(details["node"]["node_id"], shape);
            refreshed = true;
        }
    }
    assert!(refreshed, "editing lost the current native selection");
    // A pick that carries the previous frame's id must be rejected
    // silently: no wrong-node selection and no inspector refresh.
    backend
        .commands
        .send(Command::Pick {
            frame_id: first.id,
            xy,
        })
        .unwrap();
    let silence = std::time::Instant::now() + Duration::from_millis(400);
    while std::time::Instant::now() < silence {
        if let Ok(Update::ProjectInspector(details)) = backend
            .updates
            .recv_timeout(silence - std::time::Instant::now())
        {
            panic!("a stale frame id produced an inspector: {details}");
        }
    }
    backend.commands.send(Command::FrameSelection).unwrap();
    assert!(frame(&backend, &frame_key(&current)).id > second.id);
    assert!(request(&core, Method::AppGetState, json!({})).unwrap()["view"].is_null());
}

#[test]
fn viewer_import_starts_read_only_and_saves_as_a_project_folder() {
    let temp = tempfile::tempdir().unwrap();
    // Parsed paths are canonical; macOS temp dirs sit behind the /var symlink.
    let root = protocol::path::canonicalize(temp.path()).unwrap();
    let source = root.join("scene.pbrt");
    std::fs::write(&source, "WorldBegin\nShape \"sphere\"\n").unwrap();
    let host = app_core::CoreHost::start(protocol::commands::Limits::default());
    let core = host.handle();
    let _ = import_viewer(&core, source.clone()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let viewer = loop {
        let state = request(&core, Method::ProjectGetState, json!({})).unwrap();
        if state["mode"] == "viewer" {
            break state;
        }
        assert!(std::time::Instant::now() < deadline, "{state}");
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(viewer["read_only"], true);
    assert!(viewer["path"].is_null());
    assert_eq!(
        viewer["source_path"],
        protocol::path::canonicalize(source)
            .unwrap()
            .to_str()
            .unwrap()
    );
    let reference = viewer["context"]["project"].clone();
    let destination = root.join("saved");
    let job = request(
        &core,
        Method::ProjectSave,
        json!({"project":reference,"destination":destination.to_str().unwrap()}),
    )
    .unwrap();
    let done = wait_job(&core, job);
    assert_eq!(done["state"], "succeeded", "{done}");
    let saved = request(&core, Method::ProjectGetState, json!({})).unwrap();
    assert_eq!(saved["mode"], "project");
    assert_eq!(saved["read_only"], false);
    assert_eq!(saved["path"], destination.to_str().unwrap());
    assert_eq!(
        saved["context"]["project"]["project_id"],
        reference["project_id"]
    );
    assert_eq!(
        saved["context"]["project"]["activation"],
        reference["activation"]
    );
    assert!(destination.join("project.pbrtui.json").is_file());
}

#[test]
fn completed_frames_keep_only_the_latest_and_wait_for_the_matching_scene() {
    let (commands, _receiver) = mpsc::sync_channel(1);
    let (_sender, updates) = mpsc::channel();
    let backend = Backend {
        commands,
        updates,
        latest_frame: Arc::new(Mutex::new(None)),
        painted_frame: Default::default(),
        thumbnail_mailbox: Arc::new(Mutex::new(ThumbnailMailbox::default())),
        thread: None,
    };
    for id in 1..=3 {
        *backend.latest_frame.lock().unwrap() = Some(FrameUpdate {
            scene_key: "new-scene".into(),
            id,
            frame: PreviewFrame {
                width: 1,
                height: 1,
                rgba: vec![id as u8; 4],
                pick_ids: vec![id as u32],
                backend: "test".into(),
            },
            camera: ViewerCamera::frame(None, 1.),
            samples: None,
        });
    }
    assert!(backend.take_frame("old-scene").is_none());
    let latest = backend.take_frame("new-scene").unwrap();
    assert_eq!(latest.id, 3);
    assert_eq!(latest.frame.pick_ids, vec![3]);
    assert_eq!(latest.frame.rgba, vec![3; 4]);
    assert!(backend.take_frame("new-scene").is_none());
}

#[test]
fn the_new_resource_menu_summary_lists_creatable_implementations() {
    // The summary is static and drives the Contents ▸ New
    // rows; marble only exists on the spectrum side.
    let host = app_core::CoreHost::start(protocol::commands::Limits::default());
    let core = host.handle();
    let summary = resource_schema_summary(&core).unwrap();
    let material = summary["material"]["implementations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|value| value.as_str())
        .collect::<Vec<_>>();
    assert!(material.contains(&"diffuse"), "{material:?}");
    assert!(material.contains(&"mix"), "{material:?}");
    let medium: Vec<&str> = summary["medium"]["implementations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert_eq!(medium, vec!["homogeneous"]);
    let texture_float: Vec<&str> = summary["texture_float"]["implementations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    let texture_spectrum: Vec<&str> = summary["texture_spectrum"]["implementations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert!(texture_spectrum.contains(&"marble"), "{texture_spectrum:?}");
    assert!(
        !texture_float.contains(&"marble"),
        "marble has no float table: {texture_float:?}"
    );
    // The Inspector's Implementation rows: table rows where a
    // table exists, the export schema's list otherwise.
    let names = |key: &str| -> Vec<String> {
        summary[key]["implementations"]
            .as_array()
            .unwrap_or_else(|| panic!("no {key} in {summary}"))
            .iter()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect()
    };
    assert!(names("shape").contains(&"disk".to_owned()));
    assert!(names("light").contains(&"spot".to_owned()));
    assert_eq!(names("area_light"), ["diffuse"]);
    assert!(names("camera").contains(&"orthographic".to_owned()));
    assert!(names("integrator").contains(&"volpath".to_owned()));
    for key in ["film", "sampler", "pixel_filter", "accelerator"] {
        assert!(!names(key).is_empty(), "{key}");
    }
    assert!(
        summary["spectra"]
            .as_array()
            .unwrap()
            .contains(&json!("metal-Cu-eta"))
    );
    // A PBRT-imported project carries the conventional folders the menu uses.
    let (_project_temp, host, reference) = native_project("WorldBegin\nShape \"sphere\"\n");
    let core = host.handle();
    for folder in ["Materials", "Textures", "Media", "Objects"] {
        let page = project_contents_page(&core, &reference, folder, 0, 256).unwrap();
        assert_eq!(page["folder"], folder, "{folder} must exist");
    }
}

#[test]
fn a_created_resource_arrives_with_the_revision_that_holds_it() {
    // Contents ▸ New: the created entry reaches the window
    // before the state sync's new revision does, so it carries that
    // revision — inspecting it with the window's older one is refused.
    let (_temp, host, reference) = native_project("WorldBegin\nShape \"sphere\"\n");
    let core = host.handle();
    let backend = Backend::start(core.clone(), None);
    backend
        .commands
        .send(Command::Apply {
            project: reference.clone(),
            edits: vec![json!({"kind":"create_resource","resource_kind":"material",
                               "implementation":"diffuse","label":"Fresh"})],
            follow: Follow::SelectResource {
                folder: "Materials".into(),
            },
            form: None,
        })
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let (project, entry, editor_ask) = loop {
        if let Ok(Update::CreatedResource {
            project,
            entry,
            editor_ask,
        }) = backend.updates.recv_timeout(Duration::from_millis(100))
        {
            break (project, entry, editor_ask);
        }
        assert!(std::time::Instant::now() < deadline, "no created resource");
    };
    let current =
        request(&core, Method::ProjectGetState, json!({})).unwrap()["context"]["project"].clone();
    assert_eq!(project, current);
    assert_ne!(project, reference);
    let details = project_item_details(&core, &project, &entry).unwrap();
    assert_eq!(details["resource"]["label"], "Fresh");
    assert_eq!(editor_ask, None, "the Contents ▸ New flow enters rename");
}

#[test]
fn a_renamed_resource_is_inspected_at_its_new_path() {
    let (_temp, host, reference) = native_project("WorldBegin\nShape \"sphere\"\n");
    let core = host.handle();
    let applied = request(
        &core,
        Method::ProjectApply,
        json!({"project":reference,"edits":[{"kind":"create_resource","resource_kind":"material",
            "implementation":"diffuse","label":"Fresh","folder":"Materials"}]}),
    )
    .unwrap();
    let project = &applied["project"];
    let id = applied["created"][0]["id"].as_str().unwrap();
    let before = project_items(&core, project).unwrap()[id].clone();
    let edits = crate::editor::contents_tree::rename_edits(&before, "Gold", &[]);
    let applied = request(
        &core,
        Method::ProjectApply,
        json!({"project":project,"edits":edits}),
    )
    .unwrap();
    // The Inspector's refresh asks again with the entry it already shows.
    let details = project_item_details(&core, &applied["project"], &before).unwrap();
    assert_eq!(details["item"]["location"], "Materials/Gold.material");
    assert_eq!(details["resource"]["label"], "Gold");
}

#[test]
fn a_timeline_drop_creates_and_selects_the_timeline_in_one_apply() {
    let (_temp, host, reference) = native_project("WorldBegin\nShape \"sphere\"\n");
    let core = host.handle();
    let backend = Backend::start(core.clone(), None);
    let timeline = uuid::Uuid::new_v4();
    backend
        .commands
        .send(Command::Apply {
            project: reference.clone(),
            edits: vec![
                json!({"kind":"create_animation_timeline","id":timeline,
                    "location":"Shot.timeline"}),
                json!({"kind":"edit_animation_timeline","timeline":timeline,
                    "operation":{"kind":"add_track","binding":"Hero"}}),
            ],
            follow: Follow::SelectTimeline {
                timeline: timeline.to_string(),
            },
            form: None,
        })
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let state = loop {
        if let Ok(Update::AnimationState { state, .. }) =
            backend.updates.recv_timeout(Duration::from_millis(100))
            && state["timeline"] == json!(timeline.to_string())
        {
            break state;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timeline was not selected"
        );
    };
    assert_eq!(state["timeline"], json!(timeline.to_string()));
    let current =
        request(&core, Method::ProjectGetState, json!({})).unwrap()["context"]["project"].clone();
    let asset = request(
        &core,
        Method::ProjectGetAsset,
        json!({"project":current,"asset_id":timeline}),
    )
    .unwrap();
    assert_eq!(asset["media_type"], json!(project::TIMELINE_MEDIA_TYPE));
}

/// The editor numbers a new name around the files it has listed. In a folder
/// of several pages it cannot see them all, so the backend numbers it again.
#[test]
fn a_new_name_is_numbered_around_files_the_editor_has_not_listed() {
    let (_temp, host, mut reference) = native_project("WorldBegin\nShape \"sphere\"\n");
    let core = host.handle();
    let mut edits = (0..260)
        .map(|n| json!({"kind":"create_folder","path":format!("A{n:03}")}))
        .collect::<Vec<_>>();
    edits
        .extend(["New Folder", "New Folder (1)"].map(|p| json!({"kind":"create_folder","path":p})));
    edits.push(json!({"kind":"create_folder","path":"Shots"}));
    edits.extend(
        ["Shots/Timeline.timeline", "Shots/v1.2.timeline"]
            .map(|l| json!({"kind":"create_animation_timeline","location":l})),
    );
    for edits in edits.chunks(64) {
        reference = request(
            &core,
            Method::ProjectApply,
            json!({"project":reference,"edits":edits}),
        )
        .unwrap()["project"]
            .clone();
    }
    let renumbered = |edits: Value| {
        super::core_client::renumber_taken_names(&core, &reference, edits.as_array().unwrap())
    };
    assert_eq!(
        renumbered(json!([
            {"kind":"create_folder","path":"New Folder (1)"},
            {"kind":"create_animation_timeline","location":"Shots/timeline.timeline"},
            {"kind":"create_animation_timeline","location":"Shots/v1.2.timeline"},
        ])),
        Some(vec![
            json!({"kind":"create_folder","path":"New Folder (2)"}),
            json!({"kind":"create_animation_timeline","location":"Shots/timeline (1).timeline"}),
            json!({"kind":"create_animation_timeline","location":"Shots/v1.2 (1).timeline"}),
        ])
    );
    let moved = json!({"kind":"move_item","item":{},"location":"Shots/Timeline.timeline"});
    // A place the user chose stays refused; a rename takes a number.
    assert_eq!(renumbered(json!([moved])), None);
    assert!(renumbered(json!([{"kind":"rename_resource"}, moved])).is_some());

    // And the apply itself goes through with the new name.
    let backend = Backend::start(core.clone(), None);
    backend
        .commands
        .send(Command::Apply {
            project: reference.clone(),
            edits: vec![json!({"kind":"create_folder","path":"New Folder"})],
            follow: Follow::Nothing,
            form: None,
        })
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let current =
            request(&core, Method::ProjectGetState, json!({})).unwrap()["context"]["project"]
                .clone();
        let found = request(
            &core,
            Method::ProjectListContents,
            json!({"project":current,"folder":"New Folder (2)"}),
        );
        if found.is_ok() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{found:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The node editor's background create asks for the same
/// selection but no rename — the response identifies the selection, and the update the
/// session hands to the editor carries it.
#[test]
fn a_created_resource_from_the_node_editor_skips_the_rename() {
    let (_temp, host, reference) = native_project("WorldBegin\nShape \"sphere\"\n");
    let core = host.handle();
    let backend = Backend::start(core.clone(), None);
    backend
        .commands
        .send(Command::Apply {
            project: reference.clone(),
            edits: vec![json!({"kind":"create_resource","resource_kind":"texture",
                               "implementation":"checkerboard","label":"checkerboard",
                               "folder":"Textures","texture_value_type":"float"})],
            follow: Follow::SelectResourceInEditor {
                folder: "Textures".into(),
                ask: 7,
            },
            form: None,
        })
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let (project, entry, editor_ask) = loop {
        if let Ok(Update::CreatedResource {
            project,
            entry,
            editor_ask,
        }) = backend.updates.recv_timeout(Duration::from_millis(100))
        {
            break (project, entry, editor_ask);
        }
        assert!(std::time::Instant::now() < deadline, "no created resource");
    };
    let current =
        request(&core, Method::ProjectGetState, json!({})).unwrap()["context"]["project"].clone();
    assert_eq!(project, current);
    let details = project_item_details(&core, &project, &entry).unwrap();
    assert_eq!(details["resource"]["label"], "checkerboard");
    assert_eq!(editor_ask, Some(7), "the answer names the ask it settles");
    // A creation refused at a superseded reference settles its ask too.
    backend
        .commands
        .send(Command::Apply {
            project: reference.clone(),
            edits: vec![json!({"kind":"create_resource","resource_kind":"texture",
                               "implementation":"checkerboard","label":"late",
                               "folder":"Textures","texture_value_type":"float"})],
            follow: Follow::SelectResourceInEditor {
                folder: "Textures".into(),
                ask: 8,
            },
            form: None,
        })
        .unwrap();
    // A graph ask for a resource that does not exist names not_found.
    backend
        .commands
        .send(Command::ResourceGraph {
            project: current.clone(),
            resource_id: "00000000-0000-0000-0000-000000000000".into(),
        })
        .unwrap();
    let (mut failed, mut gone) = (None, None);
    while failed.is_none() || gone.is_none() {
        match backend.updates.recv_timeout(Duration::from_millis(100)) {
            Ok(Update::EditorCreateFailed(ask)) => failed = Some(ask),
            Ok(Update::ResourceGraph { graph, .. }) => gone = Some(graph),
            _ => {}
        }
        assert!(
            std::time::Instant::now() < deadline + Duration::from_secs(10),
            "no settle"
        );
    }
    assert_eq!(failed, Some(8));
    let gone = gone.unwrap();
    assert!(gone["error"].is_string(), "{gone}");
    assert_eq!(gone["error_code"], "not_found", "{gone}");
}

/// Two add-imports started together each deliver their
/// own report. The poll used one job slot, so the second import displaced
/// the first and its diagnostics never reached the Console.
/// An export the window sent puts what it left out in the Console once it
/// settles: here, an imagemap without an image nothing uses.
#[test]
fn an_export_puts_its_warnings_in_the_console() {
    let (temp, host, reference) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    // The apply's result names the revision the export must pin.
    let current = request(
        &host.handle(),
        Method::ProjectApply,
        json!({"project":reference,"edits":[{"kind":"create_resource","resource_kind":"texture",
            "implementation":"imagemap","label":"Pending","texture_value_type":"spectrum",
            "parameters":[]}]}),
    )
    .unwrap()["project"]
        .clone();
    let (tx, rx) = mpsc::channel();
    let mut display = Display {
        applied_preview_ids: Default::default(),
        next_preview_request_id: 1,
        preview_update: None,
        core: host.handle(),
        tx,
        frames: Arc::new(Mutex::new(None)),
        thumbnail_mailbox: Arc::new(Mutex::new(ThumbnailMailbox::default())),
        stopping: false,
        render_in_flight: false,
        render_pose_generation: 0,
        install_in_flight: false,
        queued_install: None,
        gpu: gpu::GpuHandle::orphan(),
        gpu_rx: gpu::orphan_rx(),
        preview_ready: false,
        camera: ViewerCamera::frame(None, 16. / 9.),
        scene_camera: None,
        synced_camera: None,
        synced_mode: None,
        view_watch_due: None,
        mode: DisplayMode::Solid,
        preview_clipping: PreviewClipping::Auto,
        size: [1280, 720],
        dirty: false,
        frame_id: 0u64,
        first_frame_id: 0,
        refining: false,
        trace_samples: None,
        trace_published: None,
        painted_frame: Default::default(),
        trace_error: None,
        normal_maps_due: false,
        logged_trace_notes: Vec::new(),
        pick_frames: BTreeMap::new(),
        last_state: Value::Null,
        last_jobs: Value::Null,
        job_ages: Default::default(),
        last_artifact: None,
        last_settings: Value::Null,
        last_project: Value::Null,
        selected_project_node: None,
        project_items: None,
        project_preview_key: None,
        project_camera_owner: None,
        project_preview_job: None,
        import_jobs: Vec::new(),
        foreground_jobs: Vec::new(),
        foreground_preview_pending: false,
        last_foreground_jobs: Value::Null,
        save_job: None,
        export_jobs: Vec::new(),
        preserve_camera: None,
        project_preview_cleanup: Vec::new(),
        preview_slot_owner: None,
        project_geometry: None,
        project_preview_base: None,
        gizmo_delta: None,
        project_pick_nodes: BTreeMap::new(),
        project_tree_snapshot: Value::Null,
        project_object_bounds: BTreeMap::new(),
        project_base_object_bounds: BTreeMap::new(),
        bone_segments: Vec::new(),
        animation_pose_generation: 0,
        animation_timeline: None,
        animation_time_seconds: 0.0,
        animation_frame: 0,
        animation_fps: None,
        animation_duration_seconds: None,
        animation_playing: false,
        animation_looping: false,
        animation_shown_frame: None,
        animation_applied_frame: None,
        render_animation_frame: None,
        animation_awaiting_frame: None,
        animation_frame_shown_at: None,
        animation_play_started_at: None,
        animation_play_start_frame: 0,
        animation_pending_absolute: None,
        animation_shown_absolute: None,
        animation_dropped_frames: 0,
        animation_state_due: None,
        animation_state_cache: Value::Null,
        pose_needs_sync: false,
        ipr_due: None,
        view_due: None,
        highlight: BTreeSet::new(),
        overlays_visible: true,
        highlight_key: None,
        logged_lit_notes: Vec::new(),
        logged_preview_warnings: Vec::new(),
        thumbnail_project: Value::Null,
        thumbnail_generation: 0,
        thumbnail_candidates: Default::default(),
        thumbnail_flight: None,
        preview_queue: Default::default(),
        preview_flight: None,
    };
    display.handle_commands([Command::Project(
        Method::ProjectExport,
        json!({"project":current,"destination":temp.path().join("bundle").display().to_string()}),
    )]);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut lines = Vec::new();
    while lines.is_empty() {
        assert!(
            Instant::now() < deadline,
            "no export warning reached the Console"
        );
        display.poll_export_warnings();
        lines.extend(rx.try_iter().filter_map(|update| match update {
            Update::Log(line) => Some(line),
            _ => None,
        }));
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with("imagemap_without_image_skipped: ") && lines[0].contains("Pending"),
        "{lines:?}"
    );
    assert!(
        display.export_jobs.is_empty(),
        "a settled export is polled once"
    );
}

/// A save the window started logs its end in the Console exactly once: the
/// line names the operation, its outcome and its measured duration, and
/// later polls never repeat it. The settled import job that built the
/// fixture stays silent — it was never observed active (first baseline).
#[test]
fn a_settled_save_logs_one_console_line() {
    let (_temp, host, reference) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let (tx, rx) = mpsc::channel();
    let mut display = Display {
        applied_preview_ids: Default::default(),
        next_preview_request_id: 1,
        preview_update: None,
        core: host.handle(),
        tx,
        frames: Arc::new(Mutex::new(None)),
        thumbnail_mailbox: Arc::new(Mutex::new(ThumbnailMailbox::default())),
        stopping: false,
        render_in_flight: false,
        render_pose_generation: 0,
        install_in_flight: false,
        queued_install: None,
        gpu: gpu::GpuHandle::orphan(),
        gpu_rx: gpu::orphan_rx(),
        preview_ready: false,
        camera: ViewerCamera::frame(None, 16. / 9.),
        scene_camera: None,
        synced_camera: None,
        synced_mode: None,
        view_watch_due: None,
        mode: DisplayMode::Solid,
        preview_clipping: PreviewClipping::Auto,
        size: [1280, 720],
        dirty: false,
        frame_id: 0u64,
        first_frame_id: 0,
        refining: false,
        trace_samples: None,
        trace_published: None,
        painted_frame: Default::default(),
        trace_error: None,
        normal_maps_due: false,
        logged_trace_notes: Vec::new(),
        pick_frames: BTreeMap::new(),
        last_state: Value::Null,
        last_jobs: Value::Null,
        job_ages: Default::default(),
        last_artifact: None,
        last_settings: Value::Null,
        last_project: Value::Null,
        selected_project_node: None,
        project_items: None,
        project_preview_key: None,
        project_camera_owner: None,
        project_preview_job: None,
        import_jobs: Vec::new(),
        foreground_jobs: Vec::new(),
        foreground_preview_pending: false,
        last_foreground_jobs: Value::Null,
        save_job: None,
        export_jobs: Vec::new(),
        preserve_camera: None,
        project_preview_cleanup: Vec::new(),
        preview_slot_owner: None,
        project_geometry: None,
        project_preview_base: None,
        gizmo_delta: None,
        project_pick_nodes: BTreeMap::new(),
        project_tree_snapshot: Value::Null,
        project_object_bounds: BTreeMap::new(),
        project_base_object_bounds: BTreeMap::new(),
        bone_segments: Vec::new(),
        animation_pose_generation: 0,
        animation_timeline: None,
        animation_time_seconds: 0.0,
        animation_frame: 0,
        animation_fps: None,
        animation_duration_seconds: None,
        animation_playing: false,
        animation_looping: false,
        animation_shown_frame: None,
        animation_applied_frame: None,
        render_animation_frame: None,
        animation_awaiting_frame: None,
        animation_frame_shown_at: None,
        animation_play_started_at: None,
        animation_play_start_frame: 0,
        animation_pending_absolute: None,
        animation_shown_absolute: None,
        animation_dropped_frames: 0,
        animation_state_due: None,
        animation_state_cache: Value::Null,
        pose_needs_sync: false,
        ipr_due: None,
        view_due: None,
        highlight: BTreeSet::new(),
        overlays_visible: true,
        highlight_key: None,
        logged_lit_notes: Vec::new(),
        logged_preview_warnings: Vec::new(),
        thumbnail_project: Value::Null,
        thumbnail_generation: 0,
        thumbnail_candidates: Default::default(),
        thumbnail_flight: None,
        preview_queue: Default::default(),
        preview_flight: None,
    };
    display.handle_commands([Command::Project(
        Method::ProjectSave,
        json!({"project": reference}),
    )]);

    fn save_end_lines(rx: &mpsc::Receiver<Update>) -> Vec<String> {
        rx.try_iter()
            .filter_map(|update| match update {
                Update::Log(line) if line.starts_with("project.save · ") => Some(line),
                _ => None,
            })
            .collect()
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut lines = Vec::new();
    while lines.is_empty() {
        assert!(
            Instant::now() < deadline,
            "the save's end never reached the Console"
        );
        display.poll_results();
        lines.extend(save_end_lines(&rx));
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with("project.save · succeeded (") && lines[0].ends_with(")"),
        "the line carries the outcome and the measured duration: {lines:?}"
    );
    // Settled once is settled: further polls stay quiet about it.
    for _ in 0..3 {
        thread::sleep(Duration::from_millis(5));
        display.poll_results();
    }
    assert!(save_end_lines(&rx).is_empty(), "a job end logs once");

    // A save the core refuses before any job starts still settles, as a
    // failure the window shows (and not only as a Console line).
    let mut stale = reference.clone();
    stale["project_id"] = json!("00000000-0000-4000-8000-000000000000");
    display.handle_commands([Command::Project(
        Method::ProjectSave,
        json!({"project": stale}),
    )]);
    let settled = rx
        .try_iter()
        .find_map(|update| match update {
            Update::SaveSettled { ok, error } => Some((ok, error)),
            _ => None,
        })
        .expect("a refused save settles");
    assert!(!settled.0 && settled.1.is_some(), "{settled:?}");
}

/// A job sent from a form (the array editor) reports a refusal at
/// submission back to that form, which otherwise would wait for a job that
/// never comes.
#[test]
fn a_refused_job_submission_settles_its_form() {
    let (_temp, host, reference) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    // Another edit moves the revision: the old reference is now stale.
    request(
        &host.handle(),
        Method::ProjectApply,
        json!({"project":reference,"edits":[{"kind":"create_resource","resource_kind":"texture",
            "implementation":"constant","label":"Moved","texture_value_type":"float"}]}),
    )
    .unwrap();
    let (tx, rx) = mpsc::channel();
    let mut display = Display {
        applied_preview_ids: Default::default(),
        next_preview_request_id: 1,
        preview_update: None,
        core: host.handle(),
        tx,
        frames: Arc::new(Mutex::new(None)),
        thumbnail_mailbox: Arc::new(Mutex::new(ThumbnailMailbox::default())),
        stopping: false,
        render_in_flight: false,
        render_pose_generation: 0,
        install_in_flight: false,
        queued_install: None,
        gpu: gpu::GpuHandle::orphan(),
        gpu_rx: gpu::orphan_rx(),
        preview_ready: false,
        camera: ViewerCamera::frame(None, 16. / 9.),
        scene_camera: None,
        synced_camera: None,
        synced_mode: None,
        view_watch_due: None,
        mode: DisplayMode::Solid,
        preview_clipping: PreviewClipping::Auto,
        size: [1280, 720],
        dirty: false,
        frame_id: 0u64,
        first_frame_id: 0,
        refining: false,
        trace_samples: None,
        trace_published: None,
        painted_frame: Default::default(),
        trace_error: None,
        normal_maps_due: false,
        logged_trace_notes: Vec::new(),
        pick_frames: BTreeMap::new(),
        last_state: Value::Null,
        last_jobs: Value::Null,
        job_ages: Default::default(),
        last_artifact: None,
        last_settings: Value::Null,
        last_project: Value::Null,
        selected_project_node: None,
        project_items: None,
        project_preview_key: None,
        project_camera_owner: None,
        project_preview_job: None,
        import_jobs: Vec::new(),
        foreground_jobs: Vec::new(),
        foreground_preview_pending: false,
        last_foreground_jobs: Value::Null,
        save_job: None,
        export_jobs: Vec::new(),
        preserve_camera: None,
        project_preview_cleanup: Vec::new(),
        preview_slot_owner: None,
        project_geometry: None,
        project_preview_base: None,
        gizmo_delta: None,
        project_pick_nodes: BTreeMap::new(),
        project_tree_snapshot: Value::Null,
        project_object_bounds: BTreeMap::new(),
        project_base_object_bounds: BTreeMap::new(),
        bone_segments: Vec::new(),
        animation_pose_generation: 0,
        animation_timeline: None,
        animation_time_seconds: 0.0,
        animation_frame: 0,
        animation_fps: None,
        animation_duration_seconds: None,
        animation_playing: false,
        animation_looping: false,
        animation_shown_frame: None,
        animation_applied_frame: None,
        render_animation_frame: None,
        animation_awaiting_frame: None,
        animation_frame_shown_at: None,
        animation_play_started_at: None,
        animation_play_start_frame: 0,
        animation_pending_absolute: None,
        animation_shown_absolute: None,
        animation_dropped_frames: 0,
        animation_state_due: None,
        animation_state_cache: Value::Null,
        pose_needs_sync: false,
        ipr_due: None,
        view_due: None,
        highlight: BTreeSet::new(),
        overlays_visible: true,
        highlight_key: None,
        logged_lit_notes: Vec::new(),
        logged_preview_warnings: Vec::new(),
        thumbnail_project: Value::Null,
        thumbnail_generation: 0,
        thumbnail_candidates: Default::default(),
        thumbnail_flight: None,
        preview_queue: Default::default(),
        preview_flight: None,
    };
    display.handle_commands([Command::Submit {
        method: Method::ProjectSetParameterValues,
        params: json!({"project":reference,"target":{"kind":"node","id":uuid::Uuid::new_v4()},
            "name":"P","windows":[{"offset":0,"values":{"kind":"floats","value":[1.0]}}]}),
        form: "parameter:n:P".into(),
    }]);
    let settled = rx
        .try_iter()
        .find_map(|update| match update {
            Update::EditSettled { form, error } => Some((form, error)),
            _ => None,
        })
        .expect("the form hears back");
    assert_eq!(settled.0, "parameter:n:P");
    assert!(
        settled
            .1
            .as_deref()
            .is_some_and(|error| error.contains("revision")),
        "{settled:?}"
    );
}

#[test]
fn parallel_imports_each_deliver_their_reports() {
    let (temp, host, reference) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let source_a = temp.path().join("a.pbrt");
    std::fs::write(&source_a, "WorldBegin\nShape \"sphere\"\nWorldEnd\n").unwrap();
    let source_b = temp.path().join("b.pbrt");
    std::fs::write(&source_b, "WorldBegin\nShape \"disk\"\nWorldEnd\n").unwrap();
    let (tx, rx) = mpsc::channel();
    let mut display = Display {
        applied_preview_ids: Default::default(),
        next_preview_request_id: 1,
        preview_update: None,
        core: host.handle(),
        tx,
        frames: Arc::new(Mutex::new(None)),
        thumbnail_mailbox: Arc::new(Mutex::new(ThumbnailMailbox::default())),
        stopping: false,
        render_in_flight: false,
        render_pose_generation: 0,
        install_in_flight: false,
        queued_install: None,
        gpu: gpu::GpuHandle::orphan(),
        gpu_rx: gpu::orphan_rx(),
        preview_ready: false,
        camera: ViewerCamera::frame(None, 16. / 9.),
        scene_camera: None,
        synced_camera: None,
        synced_mode: None,
        view_watch_due: None,
        mode: DisplayMode::Solid,
        preview_clipping: PreviewClipping::Auto,
        size: [1280, 720],
        dirty: false,
        frame_id: 0u64,
        first_frame_id: 0,
        refining: false,
        trace_samples: None,
        trace_published: None,
        painted_frame: Default::default(),
        trace_error: None,
        normal_maps_due: false,
        logged_trace_notes: Vec::new(),
        pick_frames: BTreeMap::new(),
        last_state: Value::Null,
        last_jobs: Value::Null,
        job_ages: Default::default(),
        last_artifact: None,
        last_settings: Value::Null,
        last_project: Value::Null,
        selected_project_node: None,
        project_items: None,
        project_preview_key: None,
        project_camera_owner: None,
        project_preview_job: None,
        import_jobs: Vec::new(),
        foreground_jobs: Vec::new(),
        foreground_preview_pending: false,
        last_foreground_jobs: Value::Null,
        save_job: None,
        export_jobs: Vec::new(),
        preserve_camera: None,
        project_preview_cleanup: Vec::new(),
        preview_slot_owner: None,
        project_geometry: None,
        project_preview_base: None,
        gizmo_delta: None,
        project_pick_nodes: BTreeMap::new(),
        project_tree_snapshot: Value::Null,
        project_object_bounds: BTreeMap::new(),
        project_base_object_bounds: BTreeMap::new(),
        bone_segments: Vec::new(),
        animation_pose_generation: 0,
        animation_timeline: None,
        animation_time_seconds: 0.0,
        animation_frame: 0,
        animation_fps: None,
        animation_duration_seconds: None,
        animation_playing: false,
        animation_looping: false,
        animation_shown_frame: None,
        animation_applied_frame: None,
        render_animation_frame: None,
        animation_awaiting_frame: None,
        animation_frame_shown_at: None,
        animation_play_started_at: None,
        animation_play_start_frame: 0,
        animation_pending_absolute: None,
        animation_shown_absolute: None,
        animation_dropped_frames: 0,
        animation_state_due: None,
        animation_state_cache: Value::Null,
        pose_needs_sync: false,
        ipr_due: None,
        view_due: None,
        highlight: BTreeSet::new(),
        overlays_visible: true,
        highlight_key: None,
        logged_lit_notes: Vec::new(),
        logged_preview_warnings: Vec::new(),
        thumbnail_project: Value::Null,
        thumbnail_generation: 0,
        thumbnail_candidates: Default::default(),
        thumbnail_flight: None,
        preview_queue: Default::default(),
        preview_flight: None,
    };
    display.handle_commands([
        Command::Project(
            Method::ProjectImportScene,
            json!({"project":reference,"source_path":source_a.display().to_string()}),
        ),
        Command::Project(
            Method::ProjectImportScene,
            json!({"project":reference,"source_path":source_b.display().to_string()}),
        ),
    ]);
    // Let both jobs settle on the worker, then read their outcomes from the
    // core: the first publishes, the second is stale on the first's revision.
    let jobs = request(&display.core, Method::JobList, json!({})).unwrap();
    let imports: Vec<String> = jobs["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|job| job["kind"] == "project.import_scene")
        .map(|job| job["job_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(imports.len(), 2, "{jobs}");
    let mut settled = Vec::new();
    for job_id in &imports {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let job = request(&display.core, Method::JobGet, json!({"job_id": job_id})).unwrap();
            if ["succeeded", "failed", "cancelled"]
                .contains(&job["state"].as_str().unwrap_or_default())
            {
                settled.push(job);
                break;
            }
            assert!(Instant::now() < deadline, "import did not settle: {job}");
            thread::sleep(Duration::from_millis(5));
        }
    }
    assert_eq!(settled[0]["state"], "succeeded", "{:?}", settled);
    assert_eq!(
        settled[1]["state"], "failed",
        "the second import must land stale on the first's revision: {settled:?}"
    );
    let stale_reason = settled[1]["error"]["message"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_default();

    // A Viewer reload still on its way keeps its camera intent: the failed
    // import here is not that reload.
    let pending_owner = camera_preservation::ProjectOwner::from_ref(&reference).unwrap();
    display.preserve_camera = Some(camera_preservation::CameraPreservation::new(
        "reload-job".into(),
        pending_owner,
    ));
    display.poll_import_report();
    assert!(
        display
            .preserve_camera
            .as_ref()
            .is_some_and(|intent| intent.job_id == "reload-job"),
        "an unrelated import's failure must not clear a pending reload's camera intent"
    );
    let mut statuses = Vec::new();
    let mut logs = Vec::new();
    let mut failures = Vec::new();
    let mut warnings = 0usize;
    for update in rx.try_iter() {
        match update {
            Update::Status(status) => statuses.push(status),
            Update::Log(line) => logs.push(line),
            Update::OpenFailed(message) => failures.push(message),
            Update::ImportWarnings(count) => warnings += count,
            _ => {}
        }
    }
    assert!(
        statuses.iter().any(|status| status == "Imported 1 item"),
        "the first import's summary must reach the status line: {statuses:?}"
    );
    // A failed import reports the cause, names the file and says the open
    // project is unchanged - once, as the failure the editor keeps (status
    // line, Console and Start screen), not again as a plain status or log.
    let failed = format!("Import failed: b.pbrt: {stale_reason}. The open project is unchanged.");
    assert_eq!(failures, vec![failed.clone()]);
    assert!(
        !statuses.contains(&failed) && !logs.contains(&failed),
        "the failure must not be sent twice: {statuses:?} {logs:?}"
    );
    assert_eq!(warnings, 0);
}

#[test]
fn import_failure_messages_name_the_file_and_keep_the_project() {
    let failed = json!({
        "state": "failed",
        "root_path": "/scenes/bathroom.scene.pbrt",
        "error": {"code": "parse_failed",
                  "message": "more than 250000 source files (import limit)"},
    });
    assert_eq!(
        commands::import_failure_message(&failed),
        "Import failed: bathroom.scene.pbrt: more than 250000 source files \
         (import limit). The open project is unchanged."
    );
    let refused = json!({
        "kind": "project.open",
        "state": "failed",
        "root_path": "/projects/navqa2",
        "error": {"code": "unsupported",
                  "message": "this project was saved in an older pbrt-ui format (3); \
                              open the original .pbrt file again"},
    });
    assert_eq!(
        commands::import_failure_message(&refused),
        "Open failed: navqa2: this project was saved in an older pbrt-ui format (3); \
         open the original .pbrt file again. The open project is unchanged."
    );
    let cancelled = json!({"state": "cancelled", "root_path": "/x.pbrt", "error": null});
    assert_eq!(
        commands::import_failure_message(&cancelled),
        "Import cancelled"
    );
    // No readable file name: keep the rest of
    // the sentence rather than printing an empty segment.
    let anonymous = json!({
        "state": "failed",
        "root_path": "",
        "error": {"code": "io_error", "message": "boom"},
    });
    assert_eq!(
        commands::import_failure_message(&anonymous),
        "Import failed: boom. The open project is unchanged."
    );
    let cancelled_code = json!({
        "state": "running",
        "root_path": "/x.pbrt",
        "error": {"code": "cancelled", "message": "x"},
    });
    assert_eq!(
        commands::import_failure_message(&cancelled_code),
        "Import cancelled"
    );
}

/// A Display with no renderer or jobs, for driving its state by hand.
pub(super) fn bare_display(core: app_core::CoreHandle) -> (Display, mpsc::Receiver<Update>) {
    let (tx, rx) = mpsc::channel();
    let display = Display {
        applied_preview_ids: Default::default(),
        next_preview_request_id: 1,
        preview_update: None,
        core,
        tx,
        frames: Arc::new(Mutex::new(None)),
        thumbnail_mailbox: Arc::new(Mutex::new(ThumbnailMailbox::default())),
        stopping: false,
        render_in_flight: false,
        render_pose_generation: 0,
        install_in_flight: false,
        queued_install: None,
        gpu: gpu::GpuHandle::orphan(),
        gpu_rx: gpu::orphan_rx(),
        preview_ready: false,
        camera: ViewerCamera::frame(None, 16. / 9.),
        scene_camera: None,
        synced_camera: None,
        synced_mode: None,
        view_watch_due: None,
        mode: DisplayMode::Solid,
        preview_clipping: PreviewClipping::Auto,
        size: [1280, 720],
        dirty: false,
        frame_id: 0u64,
        first_frame_id: 0,
        refining: false,
        trace_samples: None,
        trace_published: None,
        painted_frame: Default::default(),
        trace_error: None,
        normal_maps_due: false,
        logged_trace_notes: Vec::new(),
        pick_frames: BTreeMap::new(),
        last_state: Value::Null,
        last_jobs: Value::Null,
        job_ages: Default::default(),
        last_artifact: None,
        last_settings: Value::Null,
        last_project: Value::Null,
        selected_project_node: None,
        project_items: None,
        project_preview_key: None,
        project_camera_owner: None,
        project_preview_job: None,
        import_jobs: Vec::new(),
        foreground_jobs: Vec::new(),
        foreground_preview_pending: false,
        last_foreground_jobs: Value::Null,
        save_job: None,
        export_jobs: Vec::new(),
        preserve_camera: None,
        project_preview_cleanup: Vec::new(),
        preview_slot_owner: None,
        project_geometry: None,
        project_preview_base: None,
        gizmo_delta: None,
        project_pick_nodes: BTreeMap::new(),
        project_tree_snapshot: Value::Null,
        project_object_bounds: BTreeMap::new(),
        project_base_object_bounds: BTreeMap::new(),
        bone_segments: Vec::new(),
        animation_pose_generation: 0,
        animation_timeline: None,
        animation_time_seconds: 0.0,
        animation_frame: 0,
        animation_fps: None,
        animation_duration_seconds: None,
        animation_playing: false,
        animation_looping: false,
        animation_shown_frame: None,
        animation_applied_frame: None,
        render_animation_frame: None,
        animation_awaiting_frame: None,
        animation_frame_shown_at: None,
        animation_play_started_at: None,
        animation_play_start_frame: 0,
        animation_pending_absolute: None,
        animation_shown_absolute: None,
        animation_dropped_frames: 0,
        animation_state_due: None,
        animation_state_cache: Value::Null,
        pose_needs_sync: false,
        ipr_due: None,
        view_due: None,
        highlight: BTreeSet::new(),
        overlays_visible: true,
        highlight_key: None,
        logged_lit_notes: Vec::new(),
        logged_preview_warnings: Vec::new(),
        thumbnail_project: Value::Null,
        thumbnail_generation: 0,
        thumbnail_candidates: Default::default(),
        thumbnail_flight: None,
        preview_queue: Default::default(),
        preview_flight: None,
    };
    (display, rx)
}

/// F (Focus) with nothing selected frames the whole scene, like
/// Shift+F, instead of failing with "Select a project node first".
#[test]
fn frame_selection_without_a_selection_frames_everything() {
    let (_temp, host, _reference) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let (mut display, updates) = bare_display(host.handle());
    let bounds = protocol::Bounds {
        min: [-1., -1., -1.],
        max: [1., 1., 1.],
    };
    display.project_geometry = Some(protocol::geometry::GeometryManifest {
        bounds: Some(bounds.clone()),
        supported_times: vec![0.],
        ..Default::default()
    });
    display.handle_commands([Command::FrameSelection]);
    assert!(display.dirty, "framing should mark the next view dirty");
    assert_eq!(
        display.camera,
        ViewerCamera::frame(Some(&bounds), 1280. / 720.)
    );
    assert!(
        updates.try_recv().is_err(),
        "framing without a selection is not an error"
    );
}

/// F moves to the selection without turning the view or changing its fov.
#[test]
fn frame_selection_keeps_the_view_direction_and_fov() {
    let (_temp, host, reference) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let (mut display, _updates) = bare_display(host.handle());
    let roots = expanded_children(&display.core, &reference, None);
    let world = roots.as_array().unwrap().last().unwrap()["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    display.last_project = json!({"context": {"project": reference}});
    display.selected_project_node = Some(world.clone());
    display.project_pick_nodes = BTreeMap::from([(1, world)]);
    let bounds = protocol::Bounds {
        min: [-1.; 3],
        max: [1.; 3],
    };
    display.project_object_bounds = BTreeMap::from([(7, bounds.clone())]);
    display.project_geometry = Some(protocol::geometry::GeometryManifest {
        bounds: Some(bounds),
        supported_times: vec![0.],
        draws: vec![
            serde_json::from_value(json!({
                "mesh_id": 7, "shape_index": 0, "source": null, "shape_type": "sphere",
                "pick_id": 1, "reverse_orientation": false,
                "world_from_object": [[1.,0.,0.,5., 0.,1.,0.,0., 0.,0.,1.,0., 0.,0.,0.,1.]]
            }))
            .unwrap(),
        ],
        ..Default::default()
    });
    display.camera.eye = [3., 0., 0.];
    display.camera.target = [0.; 3];
    display.camera.fov_y_degrees = 20.;
    display.handle_commands([Command::FrameSelection]);
    assert_eq!(display.camera.target, [5., 0., 0.]);
    assert_eq!(display.camera.eye[1..], [0., 0.]);
    assert!(display.camera.eye[0] > 5., "{:?}", display.camera.eye);
    assert_eq!(display.camera.fov_y_degrees, 20.);
    assert!(display.dirty);
}

/// The preview draws at the Scene viewport's pixels; IPR and the shared view
/// keep its aspect at a 1280-pixel long side.
#[test]
fn the_preview_follows_the_viewport_and_ipr_keeps_its_aspect() {
    let (_temp, host, _reference) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let (mut display, _rx) = bare_display(host.handle());
    assert_eq!(display.render_size(), [1280, 720]);
    display.handle_commands([Command::Resize([900, 500])]);
    assert_eq!(display.size, [900, 500]);
    assert!(display.dirty);
    assert_eq!(display.render_size(), [1280, 711]);
    display.handle_commands([Command::Resize([300, 600])]);
    assert_eq!(display.render_size(), [640, 1280]);
    // Degenerate and huge panels stay within the renderer's limits.
    display.handle_commands([Command::Resize([1, 99_999])]);
    assert_eq!(display.size, [16, 4096]);
    // A big panel also fits the renderer's pixel budget, keeping its aspect.
    display.handle_commands([Command::Resize([4000, 3200])]);
    let [width, height] = display.size;
    assert!(width as u64 * height as u64 <= scene_view::preview::MAX_PREVIEW_PIXELS);
    assert!((width as f64 / height as f64 - 1.25).abs() < 1e-2);
}

/// New preview bindings recompute the outline even when the selection and
/// the preview key are unchanged: pick ids follow draw order, so an edit can
/// give the selected node a different id.
#[test]
fn new_preview_bindings_move_the_selection_outline() {
    let (_temp, host, _reference) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let (mut display, _rx) = bare_display(host.handle());
    display.selected_project_node = Some("b".into());
    display.install_pick_nodes(BTreeMap::from([(1, "b".to_owned())]));
    display.issue_gpu();
    assert_eq!(display.highlight, BTreeSet::from([1]));
    display.install_pick_nodes(BTreeMap::from([(1, "a".to_owned()), (2, "b".to_owned())]));
    display.issue_gpu();
    assert_eq!(display.highlight, BTreeSet::from([2]));
}

/// The Scene root is the whole scene, not an object in it: selecting it
/// outlines nothing (it used to light the Floor).
#[test]
fn the_scene_root_has_no_selection_outline() {
    let (_temp, host, _reference) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let (mut display, _rx) = bare_display(host.handle());
    display.last_project = json!({"active_scene":"scene-root"});
    display.selected_project_node = Some("scene-root".into());
    display.install_pick_nodes(BTreeMap::from([
        (1, "scene-root".to_owned()),
        (2, "child".to_owned()),
    ]));
    display.issue_gpu();
    assert!(display.highlight.is_empty());
}

/// The node editor selecting one of its value nodes retires a scene
/// node selected before: the backend refreshes a selected node's
/// inspector on every revision the selection survives (state_sync's
/// per-reference pass), and the session's `ProjectInspector` handling
/// would then move the Inspector away from the value page it shows.
/// The retiral is silent — the page is showing the value, not the node.
#[test]
fn project_deselect_retires_the_scene_node_selection() {
    let (_temp, host, reference) = native_project(
        "LookAt 0 0 5 0 0 0 0 1 0\nCamera \"perspective\"\nWorldBegin\nShape \"sphere\"\nWorldEnd\n",
    );
    let (mut display, rx) = bare_display(host.handle());
    let shape = {
        let core = &display.core;
        let world = expanded_children(core, &reference, None)
            .as_array()
            .unwrap()
            .last()
            .unwrap()["node_id"]
            .as_str()
            .unwrap()
            .to_owned();
        expanded_children(core, &reference, Some(&world))
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["kind"] == "entity")
            .map(|node| node["node_id"].as_str().unwrap().to_owned())
            .expect("the project holds a shape entity")
    };
    // A Hierarchy pick selects like this: the selection lands and the
    // node's inspector page is emitted.
    display.handle_commands([Command::ProjectSelect {
        project: reference,
        node_id: shape.clone(),
    }]);
    assert_eq!(
        display.selected_project_node.as_deref(),
        Some(shape.as_str())
    );
    let mut inspector = false;
    while let Ok(update) = rx.try_recv() {
        inspector |= matches!(update, Update::ProjectInspector(_));
    }
    assert!(inspector, "selecting a node emits its inspector page");
    // The value selection's retiral: it lands, emits nothing, and the
    // next revision's refresh has no selected node to re-emit.
    display.handle_commands([Command::ProjectDeselect]);
    assert_eq!(
        display.selected_project_node, None,
        "selecting a value retires the backend's scene node"
    );
    assert!(
        matches!(rx.try_recv(), Ok(Update::ProjectDeselected)),
        "the retiral emits only its acknowledgement — the value page keeps the Inspector"
    );
    assert!(rx.try_recv().is_err());
}

/// Edit ▸ Deselect and Esc clear a live node's selection. The
/// deselect first proves the selection — the node's Inspector details
/// were on the wire and held — then clears the node at the display, and
/// the retired node's details never come back: the deselect itself is
/// silent (the session writes the page a pick that hits nothing shows)
/// and every revision's refresh from here has no selected node to
/// re-emit.
#[test]
fn project_deselect_clears_the_selected_node_and_its_inspector_details() {
    let (_temp, host, reference) = native_project(
        "LookAt 0 0 5 0 0 0 0 1 0\nCamera \"perspective\"\nWorldBegin\nShape \"sphere\"\nWorldEnd\n",
    );
    let (mut display, rx) = bare_display(host.handle());
    let shape = {
        let core = &display.core;
        let world = expanded_children(core, &reference, None)
            .as_array()
            .unwrap()
            .last()
            .unwrap()["node_id"]
            .as_str()
            .unwrap()
            .to_owned();
        expanded_children(core, &reference, Some(&world))
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["kind"] == "entity")
            .map(|node| node["node_id"].as_str().unwrap().to_owned())
            .expect("the project holds a shape entity")
    };
    // The selection the user wants to retire, as a Hierarchy pick makes
    // it: the node's inspector details are on the wire.
    display.handle_commands([Command::ProjectSelect {
        project: reference,
        node_id: shape.clone(),
    }]);
    assert_eq!(
        display.selected_project_node.as_deref(),
        Some(shape.as_str())
    );
    let details = rx.try_recv().ok().filter(|update| {
        matches!(update, Update::ProjectInspector(details) if details["node"]["node_id"] == shape)
    });
    assert!(
        details.is_some(),
        "selecting a node emits its inspector details"
    );
    // The deselect clears the node, and the details do not come back.
    display.handle_commands([Command::ProjectDeselect]);
    assert_eq!(
        display.selected_project_node, None,
        "deselect clears the selected node"
    );
    assert!(
        matches!(rx.try_recv(), Ok(Update::ProjectDeselected)),
        "the deselect is acknowledged after any queued inspector answer"
    );
    assert!(
        rx.try_recv().is_err(),
        "the retired node's inspector details never come back"
    );
}

/// A command a form sent names that form, so a send that never reaches
/// the backend (full queue) can still settle it.
#[test]
fn form_commands_name_their_form() {
    let submit = Command::Submit {
        method: Method::ProjectSetParameterValues,
        params: json!({}),
        form: "parameter:n:P".into(),
    };
    assert_eq!(submit.form(), Some("parameter:n:P"));
    let apply = Command::Apply {
        project: json!({}),
        edits: vec![],
        follow: Follow::Nothing,
        form: Some("label:x".into()),
    };
    assert_eq!(apply.form(), Some("label:x"));
    assert_eq!(Command::Stop.form(), None);
}

/// Each preview upload after an edit re-reports the same Lit notes; the
/// Console gets each note once, and again only after it went away.
#[test]
fn lit_notes_reach_the_console_once_per_change() {
    let (_temp, host, _reference) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, rx) = bare_display(host.handle());
    let note = |reason: &str| scene_view::preview::LitNote {
        reason: reason.into(),
        material: Some("m".into()),
        draws: 2,
    };
    let logs = |rx: &mpsc::Receiver<Update>| {
        rx.try_iter()
            .filter_map(|update| match update {
                Update::Log(line) => Some(line),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    display.log_lit_notes(&[note("hair: shown as gray diffuse")]);
    assert_eq!(
        logs(&rx),
        ["Lit approximation: hair: shown as gray diffuse (m) · 2 draws"]
    );
    display.log_lit_notes(&[note("hair: shown as gray diffuse")]);
    assert!(logs(&rx).is_empty(), "unchanged notes are not repeated");
    // Two shapes approximated the same way bring the note twice: the
    // Console still gets it once per package.
    display.log_lit_notes(&[
        note("metal: shown as gray diffuse"),
        note("metal: shown as gray diffuse"),
    ]);
    let duplicated = logs(&rx);
    assert_eq!(
        duplicated,
        ["Lit approximation: metal: shown as gray diffuse (m) · 2 draws"],
        "a duplicated note within one package prints once: {duplicated:?}"
    );
    display.log_lit_notes(&[]);
    display.log_lit_notes(&[note("hair: shown as gray diffuse")]);
    assert_eq!(
        logs(&rx).len(),
        1,
        "a note that came back is reported again"
    );
    display.project_tree_snapshot = json!({"nodes":[{"object":"shape","medium_bound":true}]});
    display.log_lit_notes(&[]);
    assert_eq!(
        logs(&rx),
        ["Lit approximation: participating media are not shown in Lit"]
    );
    display.log_lit_notes(&[]);
    assert!(
        logs(&rx).is_empty(),
        "the medium hint is deduplicated like other Lit notes"
    );
    display.project_tree_snapshot = json!({"nodes":[{"object":"shape","medium_bound":false}]});
    display.log_lit_notes(&[]);
    assert!(logs(&rx).is_empty());
}

/// A preview package's warnings reach the Console once per
/// change (a preview runs after every edit; the same line must not
/// repeat), and each one counts in the status line's `unsupported` —
/// no new count field.
#[test]
fn preview_warnings_reach_the_console_once_and_count_as_unsupported() {
    let (_temp, host, _project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, updates, gpu_results, _gpu_requests) =
        display_with_gpu_channels(host.handle());
    display.project_preview_key = Some("k".into());
    let installed = |warnings: usize| gpu::InstalledData {
        key: "k".into(),
        bindings: BTreeMap::new(),
        bounds: BTreeMap::new(),
        lit_notes: vec![],
        manifest: protocol::geometry::GeometryManifest {
            supported_times: vec![0.],
            ..Default::default()
        },
        keeps_transform_base: false,
        slot: PathBuf::new(),
        // Two shapes referencing the same broken asset produce the same
        // warning twice in one package.
        diagnostics: vec![
            scene_parse::Diagnostic::warning(
                "geometry_failed",
                "cannot read broken.ply: no such file",
            );
            warnings
        ],
    };
    let drain = |rx: &mpsc::Receiver<Update>| {
        rx.try_iter()
            .fold((Vec::new(), Vec::new()), |mut both, update| {
                match update {
                    Update::Log(line) => both.0.push(line),
                    Update::Debug(text) => both.1.push(text),
                    _ => {}
                }
                both
            })
    };
    gpu_results
        .send(gpu::GpuResult::Installed(Box::new(installed(2))))
        .unwrap();
    display.poll_gpu();
    let (first_logs, first_statuses) = drain(&updates);
    assert_eq!(
        first_logs,
        ["Preview: geometry_failed: cannot read broken.ply: no such file".to_owned()],
        "a duplicated warning within one package prints once: {first_logs:?}"
    );
    assert_eq!(
        first_statuses,
        ["[debug] Project preview: 0 draws · 2 unsupported"]
    );
    // The next edit produces the same warnings: said once, not repeated.
    gpu_results
        .send(gpu::GpuResult::Installed(Box::new(installed(2))))
        .unwrap();
    display.poll_gpu();
    let (repeat_logs, repeat_statuses) = drain(&updates);
    assert!(repeat_logs.is_empty(), "the same warning repeated");
    assert_eq!(
        repeat_statuses,
        ["[debug] Project preview: 0 draws · 2 unsupported"]
    );
    // A warning that goes away and comes back is reported again.
    gpu_results
        .send(gpu::GpuResult::Installed(Box::new(installed(0))))
        .unwrap();
    display.poll_gpu();
    let (healthy_logs, healthy_statuses) = drain(&updates);
    assert!(healthy_logs.is_empty(), "a clean preview must stay quiet");
    assert_eq!(
        healthy_statuses,
        ["[debug] Project preview: 0 draws · 0 unsupported"]
    );
    gpu_results
        .send(gpu::GpuResult::Installed(Box::new(installed(2))))
        .unwrap();
    display.poll_gpu();
    let (back_logs, back_statuses) = drain(&updates);
    assert_eq!(
        back_logs.len(),
        1,
        "a returning warning is news: {back_logs:?}"
    );
    assert_eq!(
        back_statuses,
        ["[debug] Project preview: 0 draws · 2 unsupported"]
    );
}

/// An informational `media_not_previewed` diagnostic (retained data the
/// preview cannot draw, nothing dropped) reaches the Console like a
/// warning does, but must not count in the status line's `unsupported`
/// number: the project keeps the medium.
#[test]
fn preview_info_notes_reach_the_console_without_counting_as_unsupported() {
    let (_temp, host, _project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, updates, gpu_results, _gpu_requests) =
        display_with_gpu_channels(host.handle());
    display.project_preview_key = Some("k".into());
    let installed = gpu::InstalledData {
        key: "k".into(),
        bindings: BTreeMap::new(),
        bounds: BTreeMap::new(),
        lit_notes: vec![],
        manifest: protocol::geometry::GeometryManifest {
            supported_times: vec![0.],
            ..Default::default()
        },
        keeps_transform_base: false,
        slot: PathBuf::new(),
        diagnostics: vec![
            scene_parse::Diagnostic::warning(
                "geometry_failed",
                "cannot read broken.ply: no such file",
            ),
            scene_parse::Diagnostic::info(
                "media_not_previewed",
                "participating media are not drawn in Solid/Lit (MakeNamedMedium \"fog\", type cloud); render with r4 to see them",
            ),
        ],
    };
    gpu_results
        .send(gpu::GpuResult::Installed(Box::new(installed)))
        .unwrap();
    display.poll_gpu();
    let mut logs = Vec::new();
    let mut statuses = Vec::new();
    for update in updates.try_iter() {
        match update {
            Update::Log(line) => logs.push(line),
            Update::Debug(text) => statuses.push(text),
            _ => {}
        }
    }
    assert!(logs.contains(
        &"Preview: media_not_previewed: participating media are not drawn in Solid/Lit (MakeNamedMedium \"fog\", type cloud); render with r4 to see them".to_owned()
    ), "{logs:?}");
    assert!(
        logs.contains(&"Preview: geometry_failed: cannot read broken.ply: no such file".to_owned()),
        "{logs:?}"
    );
    assert_eq!(
        statuses,
        ["[debug] Project preview: 0 draws · 1 unsupported"]
    );
}

// ---------------------------------------------------------------------
// GPU worker split: the coordinator applies worker results, keeps the
// pick state, and issues renders without ever owning the renderer.

fn display_with_gpu_channels(
    core: app_core::CoreHandle,
) -> (
    Display,
    mpsc::Receiver<Update>,
    mpsc::Sender<gpu::GpuResult>,
    mpsc::Receiver<gpu::GpuRequest>,
) {
    let (mut display, updates) = bare_display(core);
    let (requests, gpu_requests) = mpsc::channel();
    let (gpu_results, gpu_rx) = mpsc::channel();
    display.gpu = gpu::GpuHandle::for_tests(requests);
    display.gpu_rx = gpu_rx;
    (display, updates, gpu_results, gpu_requests)
}

#[test]
fn external_project_view_moves_the_desktop_camera() {
    let (_temp, host, project) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let mut display = bare_display(host.handle()).0;
    display.last_project = json!({"context":{"project":project},"active_handedness":"right"});
    display.project_geometry = Some(protocol::geometry::GeometryManifest::default());
    // The display first publishes its own camera.
    display.view_due = Some(Instant::now() - Duration::from_millis(1));
    display.poll_view_sync();
    let mut remote_camera = ViewerCamera::frame(None, 1.).to_protocol();
    remote_camera.eye[0] += 10.;
    let initial = request(
        &display.core,
        Method::ProjectGetView,
        json!({"project":display.last_project["context"]["project"]}),
    )
    .unwrap();
    request(
        &display.core,
        Method::ProjectSetCamera,
        json!({
            "project":display.last_project["context"]["project"],
            "expected_view_revision":initial["view_revision"], "camera":remote_camera
        }),
    )
    .unwrap();
    remote_camera.mirror = true;
    display.view_due = Some(Instant::now() - Duration::from_millis(1));
    display.poll_view_sync();
    assert_eq!(display.camera.to_protocol(), remote_camera);
    assert!(display.camera.mirror);
    assert!(display.dirty);
}

#[test]
fn desktop_view_write_is_not_adopted_as_an_external_camera() {
    let (_temp, host, project) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let mut display = bare_display(host.handle()).0;
    display.last_project = json!({"context":{"project":project}});
    display.project_geometry = Some(protocol::geometry::GeometryManifest::default());
    display.view_due = Some(Instant::now() - Duration::from_millis(1));
    display.poll_view_sync();
    let written = display.camera.to_protocol();
    display.dirty = false;
    display.view_due = Some(Instant::now() - Duration::from_millis(1));
    display.poll_view_sync();
    assert_eq!(display.camera.to_protocol(), written);
    assert!(!display.dirty);
}

#[test]
fn an_idle_display_keeps_looking_at_the_shared_view() {
    let (_temp, host, project) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let mut display = bare_display(host.handle()).0;
    display.last_project = json!({"context":{"project":project}});
    display.project_geometry = Some(protocol::geometry::GeometryManifest::default());
    assert!(display.view_due.is_none());
    // Nothing moved here, yet the next look at the shared view is booked, so
    // a camera set by another client is noticed.
    display.poll_view_sync();
    assert!(display.view_watch_due.is_some());
    assert!(display.view_due.is_none());
}

#[test]
fn an_idle_display_adopts_camera_and_mode_without_overwriting_the_callers_view() {
    let (_temp, host, project) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let (mut display, updates) = bare_display(host.handle());
    display.last_project = json!({"context":{"project":project}});
    display.project_geometry = Some(protocol::geometry::GeometryManifest::default());
    display.view_due = Some(Instant::now() - Duration::from_millis(1));
    display.poll_view_sync();
    display.view_due = None;
    // Another client sets a camera and its own mode and size for a capture.
    let project_ref = display.last_project["context"]["project"].clone();
    let view = request(
        &display.core,
        Method::ProjectGetView,
        json!({"project":project_ref}),
    )
    .unwrap();
    let mut remote_camera = display.camera.to_protocol();
    remote_camera.eye[1] += 5.;
    let set = request(
        &display.core,
        Method::ProjectSetCamera,
        json!({"project":project_ref,"expected_view_revision":view["view_revision"],"camera":remote_camera}),
    )
    .unwrap();
    request(
        &display.core,
        Method::ProjectConfigureView,
        json!({"project":project_ref,"expected_view_revision":set["view_revision"],"mode":"lit","size":[320,200]}),
    )
    .unwrap();
    display.view_watch_due = Some(Instant::now() - Duration::from_millis(1));
    display.poll_view_sync();
    assert_eq!(display.camera.to_protocol().eye, remote_camera.eye);
    assert_eq!(display.mode, DisplayMode::Lit);
    assert!(
        updates
            .try_iter()
            .any(|update| matches!(update, Update::Mode(DisplayMode::Lit)))
    );
    let after = request(
        &display.core,
        Method::ProjectGetView,
        json!({"project":project_ref}),
    )
    .unwrap();
    assert_eq!(after["view"]["mode"], "lit");
    assert_eq!(after["view"]["size"], json!([320, 200]));
    assert!(display.view_due.is_none());
}

#[test]
fn a_view_resize_does_not_make_the_next_orbit_snap_back() {
    let (_temp, host, project) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let mut display = bare_display(host.handle()).0;
    display.last_project = json!({"context":{"project":project}});
    display.project_geometry = Some(protocol::geometry::GeometryManifest::default());
    let tick = |display: &mut Display| {
        display.view_due = Some(Instant::now() - Duration::from_millis(1));
        display.poll_view_sync();
    };
    tick(&mut display);
    // A new size goes out as configure_view, which bumps the view revision.
    display.size = [640, 480];
    tick(&mut display);
    display.camera.orbit(0.3, 0.).unwrap();
    let orbited = display.camera.to_protocol();
    tick(&mut display);
    assert_eq!(display.camera.to_protocol(), orbited);
    let shared = request(
        &display.core,
        Method::ProjectGetView,
        json!({"project":display.last_project["context"]["project"]}),
    )
    .unwrap();
    assert_eq!(
        shared["view"]["camera"],
        serde_json::to_value(orbited).unwrap()
    );
}

#[test]
fn view_scene_camera_restores_the_manifest_camera() {
    let (_temp, host, _) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let (mut display, _) = bare_display(host.handle());
    let manifest_camera = ViewerCamera::frame(None, 1.);
    display.scene_camera = Some(manifest_camera);
    display.handle_commands([Command::ViewSceneCamera]);
    assert_eq!(display.camera, manifest_camera);
    assert!(display.dirty);
}

fn tiny_frame() -> PreviewFrame {
    PreviewFrame {
        rgba: vec![1, 2, 3, 255],
        pick_ids: vec![0],
        width: 1,
        height: 1,
        backend: "headless".into(),
    }
}

#[test]
fn installed_applies_metadata_and_camera_owner() {
    let (_temp, host, _project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, updates, gpu_results, _gpu_requests) =
        display_with_gpu_channels(host.handle());
    display.project_preview_key = Some("k".into());
    let manifest = protocol::geometry::GeometryManifest {
        supported_times: vec![0.],
        ..Default::default()
    };
    gpu_results
        .send(gpu::GpuResult::Installed(Box::new(gpu::InstalledData {
            key: "k".into(),
            bindings: BTreeMap::from([(7u32, "node-a".to_owned())]),
            bounds: BTreeMap::from([(
                1u64,
                protocol::Bounds {
                    min: [0.; 3],
                    max: [1.; 3],
                },
            )]),
            lit_notes: vec![],
            diagnostics: vec![],
            keeps_transform_base: false,
            slot: PathBuf::new(),
            manifest,
        })))
        .unwrap();
    display.poll_gpu();
    assert!(display.project_geometry.is_some());
    assert_eq!(
        display.project_pick_nodes.get(&7),
        Some(&"node-a".to_owned())
    );
    assert!(display.project_object_bounds.contains_key(&1));
    // No project reference is loaded, so the owner key is empty and the
    // manifest camera takes over.
    assert_eq!(display.project_camera_owner, Some(String::new()));
    assert!(display.preview_ready);
    assert!(display.dirty);
    let mut preview = false;
    let mut status = false;
    while let Ok(update) = updates.try_recv() {
        match update {
            Update::ProjectPreview { key, pose_only } => {
                assert_eq!(key, "k");
                assert!(!pose_only);
                preview = true;
            }
            Update::Debug(text) => {
                assert!(text.starts_with("[debug] Project preview: "), "{text}");
                status = true;
            }
            _ => {}
        }
    }
    assert!(preview, "the ProjectPreview update is missing");
    assert!(status, "the preview detail update is missing");
}

#[test]
fn stale_installed_result_is_dropped() {
    let (_temp, host, _project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, updates, gpu_results, _gpu_requests) =
        display_with_gpu_channels(host.handle());
    display.project_preview_key = Some("tracked".into());
    let stale = gpu::InstalledData {
        key: "stale".into(),
        manifest: Default::default(),
        bindings: BTreeMap::new(),
        bounds: BTreeMap::new(),
        lit_notes: vec![],
        diagnostics: vec![],
        keeps_transform_base: false,
        slot: PathBuf::new(),
    };
    gpu_results
        .send(gpu::GpuResult::Installed(Box::new(stale)))
        .unwrap();
    display.poll_gpu();
    assert!(
        display.project_geometry.is_none(),
        "a stale install was applied"
    );
    assert!(!display.preview_ready);
    assert!(
        updates.try_recv().is_err(),
        "a stale install reached the console"
    );
}

/// The click answers from the picture on screen, so it counts while the next
/// one is drawn, but not once the ids belong to another preview.
#[test]
fn a_click_while_the_next_frame_is_drawn_selects_from_the_shown_frame() {
    let (_temp, host, _project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let core = host.handle();
    let state = request(&core, Method::ProjectGetState, json!({})).unwrap();
    let (mut display, _updates) = bare_display(core);
    display.project_preview_key = Some(project_preview_key(
        &state["context"]["project"],
        &state["active_scene"],
    ));
    display.preview_ready = true;
    display.install_pick_nodes(BTreeMap::from([(7, "a".to_owned())]));
    // The panel still shows frame 4 when frame 5 has just been drawn.
    display.pick_frames = [(4, 7), (5, 0)]
        .map(|(frame, pick)| {
            let frame_ids = PreviewFrame {
                pick_ids: vec![pick],
                ..tiny_frame()
            };
            (frame, frame_ids)
        })
        .into();
    display.dirty = true;
    display.render_in_flight = true;
    let click = |frame_id| Command::Pick {
        frame_id,
        xy: [0.5, 0.5],
    };
    // Before every kept frame: what it showed is not known any more.
    display.handle_commands([click(3)]);
    assert_eq!(display.selected_project_node, None);
    display.handle_commands([click(4)]);
    assert_eq!(display.selected_project_node.as_deref(), Some("a"));

    display.install_pick_nodes(BTreeMap::from([(7, "b".to_owned())]));
    display.handle_commands([click(4)]);
    assert_eq!(display.selected_project_node.as_deref(), Some("a"));
}

#[test]
fn rendered_applies_pick_state_and_publishes_frame() {
    let (_temp, host, _project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, _updates, gpu_results, _gpu_requests) =
        display_with_gpu_channels(host.handle());
    display.project_preview_key = Some("k".into());
    display.preview_ready = true;
    display.render_in_flight = true;
    let camera = ViewerCamera::frame(None, 16. / 9.);
    gpu_results
        .send(gpu::GpuResult::RenderedOk {
            id: 4,
            key: "k".into(),
            frame: PreviewFrame {
                pick_ids: vec![7, 7],
                ..tiny_frame()
            },
            camera,
            samples: None,
        })
        .unwrap();
    display.poll_gpu();
    assert_eq!(display.frame_id, 4);
    assert!(!display.render_in_flight);
    let kept = &display.pick_frames[&4];
    assert_eq!(kept.pick_ids, vec![7, 7]);
    assert!(
        kept.rgba.is_empty(),
        "the retained pick buffer carries no rgba"
    );
    let published = display.frames.lock().unwrap().take().unwrap();
    assert_eq!(published.scene_key, "k");
    assert_eq!(published.id, 4);
    assert_eq!(published.frame.pick_ids, vec![7, 7]);
    assert_eq!(published.camera.to_protocol(), camera.to_protocol());
}

#[test]
fn stale_rendered_result_is_dropped_and_in_flight_clears() {
    let (_temp, host, _project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, _updates, gpu_results, _gpu_requests) =
        display_with_gpu_channels(host.handle());
    display.project_preview_key = Some("tracked".into());
    display.preview_ready = true;
    display.render_in_flight = true;
    gpu_results
        .send(gpu::GpuResult::RenderedOk {
            id: 9,
            key: "other".into(),
            frame: tiny_frame(),
            camera: ViewerCamera::frame(None, 16. / 9.),
            samples: None,
        })
        .unwrap();
    display.poll_gpu();
    assert!(
        !display.render_in_flight,
        "the in-flight flag must clear for a stale render too"
    );
    assert_eq!(display.frame_id, 0);
    assert!(display.frames.lock().unwrap().is_none());

    display.render_in_flight = true;
    gpu_results
        .send(gpu::GpuResult::RenderSkipped {
            key: "other".into(),
        })
        .unwrap();
    display.poll_gpu();
    assert!(!display.render_in_flight);
    assert!(display.preview_ready);
    assert!(display.project_preview_job.is_none());
}

#[test]
fn install_failed_maps_stage_to_message() {
    let (_temp, host, _project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, updates, gpu_results, _gpu_requests) =
        display_with_gpu_channels(host.handle());
    display.project_preview_key = Some("k".into());
    gpu_results
        .send(gpu::GpuResult::InstallFailed {
            key: "k".into(),
            stage: gpu::InstallStage::Parse,
            message: "m".into(),
        })
        .unwrap();
    display.poll_gpu();
    match updates.recv_timeout(Duration::from_millis(500)).unwrap() {
        Update::PreviewUnavailable(Some(text)) => {
            assert_eq!(text, "Project preview parse: m")
        }
        _ => panic!("expected PreviewUnavailable after a parse failure"),
    }
    match updates.recv_timeout(Duration::from_millis(500)).unwrap() {
        Update::Status(text) => assert_eq!(text, "Project preview parse: m"),
        _ => panic!("expected a Status after a parse failure"),
    }
    gpu_results
        .send(gpu::GpuResult::InstallFailed {
            key: "k".into(),
            stage: gpu::InstallStage::Upload,
            message: "n".into(),
        })
        .unwrap();
    display.poll_gpu();
    match updates.recv_timeout(Duration::from_millis(500)).unwrap() {
        Update::PreviewUnavailable(Some(text)) => {
            assert_eq!(text, "Project preview upload: n")
        }
        _ => panic!("expected PreviewUnavailable after an upload failure"),
    }
    assert!(
        !display.preview_ready,
        "a failed install must not enable renders"
    );
}

fn rendered(id: u64, samples: Option<u32>) -> gpu::GpuResult {
    gpu::GpuResult::RenderedOk {
        id,
        key: "k".into(),
        frame: tiny_frame(),
        camera: ViewerCamera::frame(None, 16. / 9.),
        samples,
    }
}

#[test]
fn a_path_trace_continues_while_it_is_seen_and_unfinished() {
    let (_temp, host, _project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, _updates, results, requests) = display_with_gpu_channels(host.handle());
    display.project_preview_key = Some("k".into());
    display.preview_ready = true;
    display.set_mode(DisplayMode::PathTrace);
    let next = |display: &mut Display| {
        display.issue_gpu();
        match requests.try_recv() {
            Ok(gpu::GpuRequest::Render { id, .. }) => Some(id),
            _ => None,
        }
    };
    let finish = |display: &mut Display, id, samples| {
        results.send(rendered(id, Some(samples))).unwrap();
        display.poll_gpu();
    };
    assert_eq!(next(&mut display), Some(1));
    finish(&mut display, 1, 1);
    // The window has not painted the frame.
    assert_eq!(next(&mut display), None);
    display.painted_frame.store(1, Ordering::Relaxed);
    assert_eq!(next(&mut display), Some(2));
    finish(&mut display, 2, 40);
    assert_eq!((display.first_frame_id, display.frame_id), (1, 2));
    assert_eq!(display.pick_frames.keys().collect::<Vec<_>>(), [&1]);
    // A moved camera starts over.
    display.painted_frame.store(2, Ordering::Relaxed);
    display.dirty = true;
    assert_eq!(next(&mut display), Some(3));
    finish(&mut display, 3, path_trace::MAX_SAMPLES);
    assert_eq!(display.first_frame_id, 3);
    // The window may still show a refined frame of the view before.
    assert_eq!(display.pick_frames.keys().collect::<Vec<_>>(), [&1, &3]);
    // Good enough.
    display.painted_frame.store(3, Ordering::Relaxed);
    assert_eq!(next(&mut display), None);
    // Another mode does not go on by itself.
    finish(&mut display, 4, 8);
    display.painted_frame.store(4, Ordering::Relaxed);
    display.set_mode(DisplayMode::Lit);
    assert_eq!(next(&mut display), Some(5));
    results.send(rendered(5, None)).unwrap();
    display.poll_gpu();
    display.painted_frame.store(5, Ordering::Relaxed);
    assert_eq!(next(&mut display), None);
}

#[test]
fn a_failed_path_trace_is_shown_once_and_not_repeated() {
    let (_temp, host, _project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, updates, results, requests) = display_with_gpu_channels(host.handle());
    display.project_preview_key = Some("k".into());
    display.preview_ready = true;
    display.set_mode(DisplayMode::PathTrace);
    for _ in 0..2 {
        display.dirty = true;
        display.issue_gpu();
        assert!(requests.try_recv().is_ok());
        let message = "no ray queries".into();
        results
            .send(gpu::GpuResult::TraceFailed { message })
            .unwrap();
        display.poll_gpu();
        display.issue_gpu();
        assert!(requests.try_recv().is_err());
    }
    let errors = updates
        .try_iter()
        .filter(|update| matches!(update, Update::PreviewUnavailable(Some(text)) if text == "Path Trace: no ray queries"));
    assert_eq!(errors.count(), 1);
}

#[test]
fn issue_gpu_renders_when_dirty_and_ready() {
    let (_temp, host, _project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, _updates, gpu_results, gpu_requests) =
        display_with_gpu_channels(host.handle());
    display.project_preview_key = Some("k".into());
    display.preview_ready = true;
    display.dirty = false;
    display.issue_gpu();
    assert!(
        gpu_requests
            .recv_timeout(Duration::from_millis(100))
            .is_err(),
        "a clean display must not render"
    );
    display.dirty = true;
    display.issue_gpu();
    assert!(display.render_in_flight);
    assert!(!display.dirty);
    match gpu_requests
        .recv_timeout(Duration::from_millis(500))
        .unwrap()
    {
        gpu::GpuRequest::Render { id, key, .. } => {
            assert_eq!(id, 1);
            assert_eq!(key, "k");
        }
        _ => panic!("expected a Render request"),
    }
    // While the result is in flight, no second render may be issued.
    display.dirty = true;
    display.issue_gpu();
    assert!(
        gpu_requests
            .recv_timeout(Duration::from_millis(100))
            .is_err(),
        "a render was issued while one was in flight"
    );
    // After the result lands, the pending dirty flag re-issues.
    gpu_results
        .send(gpu::GpuResult::RenderedOk {
            id: 1,
            key: "k".into(),
            frame: tiny_frame(),
            camera: ViewerCamera::frame(None, 16. / 9.),
            samples: None,
        })
        .unwrap();
    display.poll_gpu();
    display.issue_gpu();
    match gpu_requests
        .recv_timeout(Duration::from_millis(500))
        .unwrap()
    {
        gpu::GpuRequest::Render { id, .. } => assert_eq!(id, 2),
        _ => panic!("expected the second Render request"),
    }
}

#[test]
fn install_slot_keeps_newest_and_flushes_after_result() {
    let (_temp, host, _project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let (mut display, updates, gpu_results, gpu_requests) =
        display_with_gpu_channels(host.handle());
    display.project_preview_key = Some("k2".into());
    display.install_in_flight = true;
    display.enqueue_install("k1".into(), "j1".into(), PathBuf::from("/a"), None);
    display.enqueue_install("k2".into(), "j2".into(), PathBuf::from("/b"), None);
    match display.queued_install.as_ref() {
        Some((key, job, slot, manifest)) => {
            assert_eq!(key, "k2");
            assert_eq!(job, "j2");
            assert_eq!(slot, &PathBuf::from("/b"));
            assert!(manifest.is_none(), "a job's install reads the slot");
        }
        None => panic!("the newest queued install was dropped"),
    }
    // A terminal result lets the queued install through; the stale k1
    // failure itself must stay silent.
    gpu_results
        .send(gpu::GpuResult::InstallFailed {
            key: "k1".into(),
            stage: gpu::InstallStage::Parse,
            message: "late".into(),
        })
        .unwrap();
    display.poll_gpu();
    assert!(display.install_in_flight);
    match gpu_requests
        .recv_timeout(Duration::from_millis(500))
        .unwrap()
    {
        gpu::GpuRequest::Install {
            key,
            job_id,
            slot,
            manifest,
        } => {
            assert_eq!(key, "k2");
            assert_eq!(job_id, "j2");
            assert_eq!(slot, PathBuf::from("/b"));
            assert!(manifest.is_none(), "a job's install reads the slot");
        }
        _ => panic!("expected the flushed Install"),
    }
    assert!(
        updates.try_recv().is_err(),
        "a stale install failure reached the console"
    );
    assert!(display.queued_install.is_none());
    // The second terminal result empties the slot: no further sends.
    gpu_results
        .send(gpu::GpuResult::InstallFailed {
            key: "k2".into(),
            stage: gpu::InstallStage::Parse,
            message: "m".into(),
        })
        .unwrap();
    display.poll_gpu();
    assert!(!display.install_in_flight);
    assert!(
        gpu_requests
            .recv_timeout(Duration::from_millis(100))
            .is_err(),
        "an install was sent with an empty queue"
    );
}

#[test]
fn poll_results_updates_cards_without_gpu_results() {
    let (_temp, host, _project) = native_project("WorldBegin\nShape \"sphere\"\n");
    let core = host.handle();
    let (mut display, updates, _gpu_results, _gpu_requests) =
        display_with_gpu_channels(core.clone());
    display.last_project =
        request(&core, Method::AppGetState, json!({})).unwrap()["project"].clone();
    display
        .foreground_jobs
        .push(("no-such-job".into(), "Op".into(), 0));
    display.poll_results();
    match updates.recv_timeout(Duration::from_secs(2)).unwrap() {
        Update::ForegroundJobs(jobs) => {
            let rows = jobs["jobs"].as_array().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["job_id"], "no-such-job");
            assert_eq!(rows[0]["state"], "running");
            assert_eq!(rows[0]["phase"], "Checking status…");
        }
        _ => panic!("expected a ForegroundJobs update"),
    }
}

// ----------------------------------------------------------------------
// Transform-only changes use the fast path.

#[test]
fn transform_edits_apply_absolute_poses_to_the_installed_base() {
    let (temp, host, project) = native_project(
        "WorldBegin\nAttributeBegin\nTranslate 1 2 3\nShape \"sphere\"\nAttributeEnd\n",
    );
    let core = host.handle();
    let translate = searched_hit(&core, &project, "translate")["node_id"].clone();
    let (mut display, _updates, gpu_results, gpu_requests) =
        display_with_gpu_channels(core.clone());
    display.sync_state();
    let initial = accept_resource_update(&mut display, &gpu_requests, &gpu_results);
    let protocol::preview_update::PreviewUpdate::InstallBase {
        ids: initial_ids,
        frame,
        ..
    } = initial
    else {
        panic!("initial synchronization installs the base");
    };
    let initial_draw = frame.draws[0].world_from_object[0];
    assert!(display.project_preview_job.is_none());

    for to in [[4., 5., 6.], [7., 8., 9.], [1., 2., 3.]] {
        request(
            &core,
            Method::ProjectApply,
            json!({"project":current_reference(&core),"edits":[
            {"kind":"set_transform","node_id":translate,
             "value":{"kind":"translate","value":to}}]}),
        )
        .unwrap();
        display.sync_state();
        let update = accept_resource_update(&mut display, &gpu_requests, &gpu_results);
        let protocol::preview_update::PreviewUpdate::ApplyFrame { ids, frame } = update else {
            panic!("transform edits should reuse the base and appearance resources");
        };
        assert_eq!(ids.base, initial_ids.base);
        assert_eq!(ids.appearance_gen, initial_ids.appearance_gen);
        assert!(translations_match(
            frame.draws[0].world_from_object[0],
            translated_draw(initial_draw, [1., 2., 3.], to)
        ));
        assert!(display.project_preview_job.is_none());
    }

    let slot = temp.path().join("preview-referee");
    let project = current_reference(&core);
    let job = request(
        &core,
        Method::ProjectPreview,
        json!({"project":project,"destination":slot.display().to_string()}),
    )
    .unwrap();
    assert_eq!(wait_job(&core, job)["state"], "succeeded");
    let packaged = scene_parse::read_preview_manifest(&slot).unwrap();
    let displayed = display.project_geometry.as_ref().unwrap();
    assert_eq!(packaged.draws, displayed.draws);
}

fn wait_for_resource_update(
    display: &mut Display,
    requests: &mpsc::Receiver<gpu::GpuRequest>,
) -> (String, protocol::preview_update::PreviewUpdate) {
    let started = Instant::now();
    loop {
        display.poll_preview_update();
        match requests.try_recv() {
            Ok(gpu::GpuRequest::ApplyUpdate { adopt, update, .. }) => return (adopt, *update),
            Ok(gpu::GpuRequest::Clear | gpu::GpuRequest::UpdateDraws { .. }) => continue,
            Ok(_) => panic!("expected an in-memory preview update"),
            Err(mpsc::TryRecvError::Disconnected) => panic!("GPU request channel closed"),
            Err(mpsc::TryRecvError::Empty) => {
                assert!(
                    display.preview_update.is_some(),
                    "in-memory preparation ended without an update"
                );
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "timed out waiting for preview resources"
                );
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

fn accept_resource_update(
    display: &mut Display,
    requests: &mpsc::Receiver<gpu::GpuRequest>,
    results: &mpsc::Sender<gpu::GpuResult>,
) -> protocol::preview_update::PreviewUpdate {
    use protocol::preview_update::PreviewUpdate;
    let (key, update) = wait_for_resource_update(display, requests);
    let ids = match &update {
        PreviewUpdate::InstallBase { ids, .. }
        | PreviewUpdate::UpdateAppearance { ids, .. }
        | PreviewUpdate::ApplyFrame { ids, .. }
        | PreviewUpdate::UpToDate { ids } => *ids,
        PreviewUpdate::Waiting { .. } => panic!("an incomplete resource update reached the worker"),
    };
    results
        .send(gpu::GpuResult::PreviewApplied {
            key,
            ids,
            bounds: None,
        })
        .unwrap();
    display.poll_gpu();
    update
}

/// The project reference at the current revision.
fn current_reference(core: &app_core::CoreHandle) -> Value {
    request(core, Method::ProjectGetState, json!({})).unwrap()["context"]["project"].clone()
}

/// The world-space translation column of a row-major 4x4.
fn translation_column(matrix: [f64; 16]) -> [f64; 3] {
    [matrix[3], matrix[7], matrix[11]]
}

fn translations_match(matrix: [f64; 16], at: [f64; 3]) -> bool {
    translation_column(matrix)
        .iter()
        .zip(at)
        .all(|(moved, expected)| (moved - expected).abs() < 1e-9)
}

/// Preview mesh coordinates retain a local origin offset from tessellation.
fn translated_draw(initial: [f64; 16], from: [f64; 3], to: [f64; 3]) -> [f64; 3] {
    let initial = translation_column(initial);
    std::array::from_fn(|axis| initial[axis] + (to[axis] - from[axis]))
}

/// The first search hit for one query, with its ancestor path.
fn searched_hit(core: &app_core::CoreHandle, reference: &Value, query: &str) -> Value {
    let hits = request(
        core,
        Method::ProjectSearchNodes,
        json!({"project":reference,"query":query}),
    )
    .unwrap_or_else(|error| panic!("query {query} must answer: {error}"));
    assert_eq!(hits["total"], 1, "exactly one node matches {query}: {hits}");
    hits["nodes"][0].clone()
}

/// The Translate whose scope is the hit's (same parent), among the
/// search's translate hits.
fn translate_beside(core: &app_core::CoreHandle, reference: &Value, sibling: &Value) -> String {
    let hits = request(
        core,
        Method::ProjectSearchNodes,
        json!({"project":reference,"query":"translate"}),
    )
    .expect("the translates are searchable");
    hits["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["path"] == sibling["path"])
        .map(|node| node["node_id"].as_str().unwrap().to_owned())
        .unwrap_or_else(|| panic!("no Translate beside the hit {sibling}"))
}

#[test]
fn light_and_shape_edits_apply_together_without_reinstalling_resources() {
    let (temp, host, project) = native_project(
        "WorldBegin\nAttributeBegin\nTranslate 1 2 3\nLightSource \"point\"\nAttributeEnd\n\
         AttributeBegin\nTranslate -1 0 0\nShape \"sphere\"\nAttributeEnd\n",
    );
    let core = host.handle();
    let light = searched_hit(&core, &project, "lightsource");
    let light_translate = translate_beside(&core, &project, &light);
    let shape = searched_hit(&core, &project, "shape");
    let shape_translate = translate_beside(&core, &project, &shape);
    let (mut display, updates, results, requests) = display_with_gpu_channels(core.clone());
    display.sync_state();
    accept_resource_update(&mut display, &requests, &results);
    let initial_draw = display.project_geometry.as_ref().unwrap().draws[0].world_from_object[0];
    for (light_translation, shape_translation) in [
        ([4., 5., 6.], [-1., 0., 0.]),
        ([7., 8., 9.], [2., 3., 4.]),
        ([1., 2., 3.], [-1., 0., 0.]),
    ] {
        request(
            &core,
            Method::ProjectApply,
            json!({"project":current_reference(&core),"edits":[
            {"kind":"set_transform","node_id":light_translate,
             "value":{"kind":"translate","value":light_translation}},
            {"kind":"set_transform","node_id":shape_translate,
             "value":{"kind":"translate","value":shape_translation}}]}),
        )
        .unwrap();
        display.sync_state();
        assert!(display.project_preview_job.is_none());
        let update = accept_resource_update(&mut display, &requests, &results);
        let protocol::preview_update::PreviewUpdate::ApplyFrame { frame, .. } = update else {
            panic!("shape and light transforms share one placement update");
        };
        assert!(translations_match(
            frame.lights[0].world_from_light,
            light_translation
        ));
        assert!(translations_match(
            frame.draws[0].world_from_object[0],
            translated_draw(initial_draw, [-1., 0., 0.], shape_translation)
        ));
        assert_eq!(
            frame.lights[0].entity_id.as_ref().unwrap().as_str(),
            light["node_id"]
        );
        let key = display.project_preview_key.as_ref().unwrap();
        assert!(updates.try_iter().any(|update| matches!(update, Update::ProjectPreview { key: published, .. } if &published == key)));
    }
    let slot = temp.path().join("preview-referee");
    let project = current_reference(&core);
    let job = request(
        &core,
        Method::ProjectPreview,
        json!({"project":project,"destination":slot.display().to_string()}),
    )
    .unwrap();
    assert_eq!(wait_job(&core, job)["state"], "succeeded");
    let packaged = scene_parse::read_preview_manifest(&slot).unwrap();
    let displayed = display.project_geometry.as_ref().unwrap();
    assert_eq!(packaged.draws, displayed.draws);
    assert_eq!(packaged.lights, displayed.lights);
}

/// A fast answer whose delta ids name nothing installed —
/// here a shape whose geometry failed to build (radius 0), so the base
/// has no draw pinned to it and no light either — declines, and the
/// typed resource fallback prepares it in memory. A rejected GPU update
/// falls back to a package so drawing can resume.
#[test]
fn rejected_resource_update_falls_back_to_a_preview_package() {
    let (_temp, host, project) = native_project(
        "LookAt 0 0 5 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" [45]\n\
         Film \"rgb\" \"integer xresolution\" [16] \"integer yresolution\" [16]\n\
         WorldBegin\nAttributeBegin\nTranslate 1 2 3\n\
         Shape \"sphere\" \"float radius\" [0]\nAttributeEnd\n\
         Shape \"sphere\"\nWorldEnd\n",
    );
    let core = host.handle();
    let active_scene = request(&core, Method::ProjectGetState, json!({}))
        .expect("the project state answers")["active_scene"]
        .clone();
    let key_of = |reference: &Value| project_preview_key(reference, &active_scene);
    let hits = request(
        &core,
        Method::ProjectSearchNodes,
        json!({"project":project,"query":"shape"}),
    )
    .expect("the shapes are searchable");
    assert_eq!(
        hits["total"], 2,
        "both shape nodes exist — one draws, one failed: {hits}"
    );
    let translate_node = searched_hit(&core, &project, "translate");
    let translate = translate_node["node_id"].as_str().unwrap().to_owned();

    let (mut display, updates, gpu_results, gpu_requests) = display_with_gpu_channels(core.clone());
    display.sync_state();
    accept_resource_update(&mut display, &gpu_requests, &gpu_results);
    assert_eq!(display.project_geometry.as_ref().unwrap().draws.len(), 1);
    for _ in updates.try_iter() {}

    // The move: the core answers fast (the failed shape is a transform-only
    // change naming its entity), but no base draw or light carries that
    // id — only a rebuild can produce what the edited document holds.
    request(
        &core,
        Method::ProjectApply,
        json!({"project":current_reference(&core),"edits":[
            {"kind":"set_transform","node_id":translate,
             "value":{"kind":"translate","value":[4., 5., 6.]}}]}),
    )
    .expect("the move applies");
    display.sync_state();
    let (adopt, update) = wait_for_resource_update(&mut display, &gpu_requests);
    assert!(display.project_preview_job.is_none());
    gpu_results
        .send(gpu::GpuResult::PreviewUpdateFailed {
            key: adopt,
            request_id: update.request_id(),
            message: "the GPU rejected the prepared preview".into(),
            confirmed: None,
        })
        .unwrap();
    display.poll_gpu();
    let job_id = display
        .project_preview_job
        .as_ref()
        .map(|(job, _)| job.clone())
        .unwrap();
    assert_eq!(
        wait_job(&core, json!({"job_id": job_id}))["state"],
        "succeeded"
    );
    display.poll_project_preview();
    let (rebuilt_key, rebuilt_slot) = match gpu_requests.try_recv() {
        Ok(gpu::GpuRequest::Install { key, slot, .. }) => (key, slot),
        _ => panic!("the full rebuild installs its package"),
    };
    let moved = current_reference(&core);
    assert_eq!(rebuilt_key, key_of(&moved));
    gpu_results
        .send(gpu::GpuResult::Installed(Box::new(gpu::InstalledData {
            key: rebuilt_key.clone(),
            bindings: BTreeMap::new(),
            bounds: BTreeMap::new(),
            lit_notes: vec![],
            diagnostics: vec![],
            keeps_transform_base: false,
            slot: rebuilt_slot.clone(),
            manifest: scene_parse::read_preview_manifest(&rebuilt_slot).unwrap(),
        })))
        .unwrap();
    display.poll_gpu();
    assert!(display.project_preview_job.is_none());
    assert_eq!(
        display.project_preview_key.as_deref(),
        Some(key_of(&moved).as_str())
    );
}

/// A display thread state over `core`, sending its updates to `tx`.
fn test_display(core: app_core::CoreHandle, tx: mpsc::Sender<Update>) -> Display {
    Display {
        applied_preview_ids: Default::default(),
        next_preview_request_id: 1,
        preview_update: None,
        core,
        tx,
        frames: Arc::new(Mutex::new(None)),
        thumbnail_mailbox: Arc::new(Mutex::new(ThumbnailMailbox::default())),
        stopping: false,
        render_in_flight: false,
        render_pose_generation: 0,
        install_in_flight: false,
        queued_install: None,
        gpu: gpu::GpuHandle::orphan(),
        gpu_rx: gpu::orphan_rx(),
        preview_ready: false,
        camera: ViewerCamera::frame(None, 16. / 9.),
        scene_camera: None,
        synced_camera: None,
        synced_mode: None,
        view_watch_due: None,
        mode: DisplayMode::Solid,
        preview_clipping: PreviewClipping::Auto,
        size: [1280, 720],
        dirty: false,
        frame_id: 0u64,
        first_frame_id: 0,
        refining: false,
        trace_samples: None,
        trace_published: None,
        painted_frame: Default::default(),
        trace_error: None,
        normal_maps_due: false,
        logged_trace_notes: Vec::new(),
        pick_frames: BTreeMap::new(),
        last_state: Value::Null,
        last_jobs: Value::Null,
        job_ages: Default::default(),
        last_artifact: None,
        last_settings: Value::Null,
        last_project: Value::Null,
        selected_project_node: None,
        project_items: None,
        project_preview_key: None,
        project_camera_owner: None,
        project_preview_job: None,
        import_jobs: Vec::new(),
        foreground_jobs: Vec::new(),
        foreground_preview_pending: false,
        last_foreground_jobs: Value::Null,
        save_job: None,
        export_jobs: Vec::new(),
        preserve_camera: None,
        project_preview_cleanup: Vec::new(),
        preview_slot_owner: None,
        project_geometry: None,
        project_preview_base: None,
        gizmo_delta: None,
        project_pick_nodes: BTreeMap::new(),
        project_tree_snapshot: Value::Null,
        project_object_bounds: BTreeMap::new(),
        project_base_object_bounds: BTreeMap::new(),
        bone_segments: Vec::new(),
        animation_pose_generation: 0,
        animation_timeline: None,
        animation_time_seconds: 0.0,
        animation_frame: 0,
        animation_fps: None,
        animation_duration_seconds: None,
        animation_playing: false,
        animation_looping: false,
        animation_shown_frame: None,
        animation_applied_frame: None,
        render_animation_frame: None,
        animation_awaiting_frame: None,
        animation_frame_shown_at: None,
        animation_play_started_at: None,
        animation_play_start_frame: 0,
        animation_pending_absolute: None,
        animation_shown_absolute: None,
        animation_dropped_frames: 0,
        animation_state_due: None,
        animation_state_cache: Value::Null,
        pose_needs_sync: false,
        ipr_due: None,
        view_due: None,
        highlight: BTreeSet::new(),
        overlays_visible: true,
        highlight_key: None,
        logged_lit_notes: Vec::new(),
        logged_preview_warnings: Vec::new(),
        thumbnail_project: Value::Null,
        thumbnail_generation: 0,
        thumbnail_candidates: Default::default(),
        thumbnail_flight: None,
        preview_queue: Default::default(),
        preview_flight: None,
    }
}

/// Auto clipping is recomputed for the eye of every preview render, not
/// only when the camera is aligned or framed.
#[test]
fn every_preview_render_uses_clipping_for_its_current_eye() {
    let (_temp, host, _reference) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let (tx, _updates) = mpsc::channel();
    let mut display = test_display(host.handle(), tx);
    let (requests, request_rx) = mpsc::channel();
    display.gpu = gpu::GpuHandle::for_tests(requests);
    display.project_geometry = Some(protocol::geometry::GeometryManifest {
        bounds: Some(protocol::geometry::Bounds {
            min: [-500_000.; 3],
            max: [500_000.; 3],
        }),
        ..Default::default()
    });
    display.preview_ready = true;
    display.project_preview_key = Some("clipping-test".into());
    display.camera.eye = [0.; 3];
    display.camera.target = [0., 0., -1.];
    display.dirty = true;

    display.issue_gpu();

    let request = request_rx.try_recv().expect("a preview render request");
    let gpu::GpuRequest::Render { camera, .. } = request else {
        panic!("expected a preview render request");
    };
    let floor = (camera.far * 1e-5).max(0.001);
    assert!(camera.far >= 500_000. * 3f64.sqrt(), "far={}", camera.far);
    assert!(
        (camera.near - floor).abs() <= floor * 1e-12,
        "near={} floor={floor} far={}",
        camera.near,
        camera.far
    );
}

/// A path trace gathers samples for a while; a moved camera must not wait.
#[test]
fn a_new_view_hurries_the_render_under_way() {
    let (_temp, host, _reference) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let (mut display, _updates, _results, requests) = display_with_gpu_channels(host.handle());
    let hurry = display.gpu.hurry.clone();
    display.preview_ready = true;
    display.project_preview_key = Some("hurry-test".into());
    display.dirty = true;
    display.issue_gpu();
    display.issue_gpu();
    assert!(!hurry.load(Ordering::Relaxed), "nothing newer waits");

    display.dirty = true;
    display.issue_gpu();
    assert!(hurry.load(Ordering::Relaxed));

    display.render_in_flight = false;
    display.issue_gpu();
    assert!(
        !hurry.load(Ordering::Relaxed),
        "the new view takes its time"
    );
    assert_eq!(requests.try_iter().count(), 2);
}

/// Manual clipping reaches the render request (and therefore the pick
/// buffer and instance drop's camera).
#[test]
fn manual_preview_clipping_reaches_the_render_request() {
    let (_temp, host, _reference) = native_project("WorldBegin\nShape \"sphere\"\nWorldEnd\n");
    let (tx, _updates) = mpsc::channel();
    let mut display = test_display(host.handle(), tx);
    let (requests, request_rx) = mpsc::channel();
    display.gpu = gpu::GpuHandle::for_tests(requests);
    display.project_geometry = Some(protocol::geometry::GeometryManifest {
        bounds: Some(protocol::geometry::Bounds {
            min: [-1.; 3],
            max: [1.; 3],
        }),
        ..Default::default()
    });
    display.preview_ready = true;
    display.project_preview_key = Some("manual-clipping-test".into());
    let manual = PreviewClipping::manual(0.05, 42.).unwrap();
    display.handle_commands([Command::PreviewClipping(manual)]);
    display.dirty = true;

    display.issue_gpu();

    let request = request_rx.try_recv().expect("a preview render request");
    let gpu::GpuRequest::Render { camera, .. } = request else {
        panic!("expected a preview render request");
    };
    assert_eq!((camera.near, camera.far), (0.05, 42.));
}

/// A render the core refuses before any job starts (no renderer here)
/// reaches the window with its reason, for the Render panel to show.
#[test]
fn a_refused_render_carries_its_reason() {
    let (_temp, host, _reference) = native_project(
        "LookAt 0 0 5 0 0 0 0 1 0\nCamera \"perspective\"\nWorldBegin\nShape \"sphere\"\nWorldEnd\n",
    );
    let (tx, rx) = mpsc::channel();
    let mut display = test_display(host.handle(), tx);
    display.handle_commands([Command::Render {
        view: false,
        through_camera: false,
    }]);
    let reason = rx
        .try_iter()
        .find_map(|update| match update {
            Update::RenderRequestFailed(reason) => Some(reason),
            _ => None,
        })
        .expect("the refusal reaches the window");
    assert!(reason.contains("--renderer-path"), "{reason}");
}

// ----------------------------------------------------------------------
// Animation pose events: matrix-only updates against the same base preview.

struct AnimationDisplay {
    _temp: tempfile::TempDir,
    _host: app_core::CoreHost,
    display: Display,
    updates: mpsc::Receiver<Update>,
    _gpu_results: mpsc::Sender<gpu::GpuResult>,
    gpu_requests: mpsc::Receiver<gpu::GpuRequest>,
    project: Value,
    timeline_id: project::AssetId,
    camera_id: Option<project::NodeId>,
    original_draws: Vec<protocol::geometry::DrawRecord>,
    original_ids: protocol::preview_update::AppliedIds,
    original_preview_key: String,
}

fn animation_ready_display() -> AnimationDisplay {
    animation_ready_display_from("WorldBegin\nShape \"sphere\"\nWorldEnd\n")
}

fn animation_ready_display_from(source: &str) -> AnimationDisplay {
    animation_ready_display_with_timing(source, 24, 1.0)
}

fn animation_ready_display_with_timing(
    source: &str,
    fps: u32,
    duration_seconds: f64,
) -> AnimationDisplay {
    let (temp, host, project) = native_project(source);
    let core = host.handle();
    request(
        &core,
        Method::ProjectSave,
        json!({"project":project.clone()}),
    )
    .unwrap();
    let current = request(&core, Method::AppGetState, json!({})).unwrap();
    let root = current["project"]["path"].as_str().unwrap().to_owned();
    request(
        &core,
        Method::ProjectClose,
        json!({"expected_current":current["project"]["context"].clone(),"discard_unsaved":true}),
    )
    .unwrap();
    drop(host);

    let (mut store, mut session) =
        project::FolderStore::open_project(std::path::Path::new(&root)).unwrap();
    session
        .enable_temporary_payload_staging(&std::path::Path::new(&root).join("Assets"))
        .unwrap();
    let scene_id = session.document().default_scene.unwrap();
    let camera_id = session
        .document()
        .scenes
        .values()
        .flat_map(|scene| scene.nodes.values())
        .find(|node| {
            matches!(
                node.data,
                project::NodeKind::Entity {
                    entity: project::EntityKind::Camera,
                    ..
                }
            )
        })
        .map(|node| node.id);
    let shape_id = session
        .document()
        .scenes
        .get(&scene_id)
        .unwrap()
        .nodes
        .values()
        .find(|node| {
            matches!(
                node.data,
                project::NodeKind::Entity {
                    entity: project::EntityKind::Shape,
                    ..
                }
            )
        })
        .unwrap()
        .id;
    let revision = session.revision();
    let mut animator_edits = vec![project::Edit::SetAnimator {
        node: shape_id,
        animator: Some(project::Animator {
            binding: "Actor".into(),
        }),
        binding_override: None,
    }];
    if let Some(camera_id) = camera_id {
        animator_edits.push(project::Edit::SetAnimator {
            node: camera_id,
            animator: Some(project::Animator {
                binding: "Camera".into(),
            }),
            binding_override: None,
        });
    }
    session.apply(&revision, &animator_edits).unwrap();
    let receipt = store.save(&session.snapshot()).unwrap();
    session.mark_saved(&receipt).unwrap();
    drop(session);
    drop(store);

    let clip_id = project::AssetId::new();
    let timeline_id = project::AssetId::new();
    let clip = project::AnimationClip {
        default_binding: None,
        format: 1,
        duration_seconds,
        channels: vec![project::AnimationChannel {
            target_path: vec![],
            property: project::AnimationProperty::Translation,
            expression: None,
            interpolation: project::AnimationInterpolation::Linear,
            keys: vec![
                project::AnimationKey {
                    time_seconds: 0.0,
                    value: vec![0.0, 0.0, 0.0],
                    in_tangent: None,
                    out_tangent: None,
                },
                project::AnimationKey {
                    time_seconds: duration_seconds,
                    value: vec![5.0, 0.0, 0.0],
                    in_tangent: None,
                    out_tangent: None,
                },
            ],
        }],
    };
    let timeline = project::AnimationTimeline {
        format: 1,
        fps,
        duration_seconds,
        tracks: vec![project::AnimationTrack {
            name: None,
            binding: "Actor".into(),
            placements: vec![project::AnimationPlacement {
                id: uuid::Uuid::new_v4(),
                clip: clip_id,
                start_seconds: 0.0,
                source_start_seconds: 0.0,
                duration_seconds,
                hold: false,
            }],
        }],
    };
    let assets = std::path::Path::new(&root).join("Assets");
    std::fs::create_dir_all(&assets).unwrap();
    let clip_bytes = serde_json::to_vec(&clip).unwrap();
    let timeline_bytes = serde_json::to_vec(&timeline).unwrap();
    let write_asset = |path: std::path::PathBuf,
                       id: project::AssetId,
                       _location: &str,
                       media_type: &str,
                       bytes: &[u8],
                       references: &[project::AssetId]| {
        use sha2::Digest as _;
        std::fs::write(&path, bytes).unwrap();
        let meta = json!({
            "format":"pbrt-ui.meta/2",
            "id":id.0,
            "kind":"asset",
            "media_type":media_type,
            "sha256":format!("{:x}", sha2::Sha256::digest(bytes)),
            "size":bytes.len(),
            "references":references,
        });
        std::fs::write(
            path.with_file_name(format!(
                "{}.meta",
                path.file_name().unwrap().to_string_lossy()
            )),
            serde_json::to_vec(&meta).unwrap(),
        )
        .unwrap();
    };
    write_asset(
        assets.join("Walk.animclip"),
        clip_id,
        "Walk.animclip",
        project::CLIP_MEDIA_TYPE,
        &clip_bytes,
        &[],
    );
    write_asset(
        assets.join("Shot.timeline"),
        timeline_id,
        "Shot.timeline",
        project::TIMELINE_MEDIA_TYPE,
        &timeline_bytes,
        &[clip_id],
    );

    let host = if let Some(capture) = std::env::var_os("PBRT_UI_CAPTURE") {
        let services = std::sync::Arc::new(project::jobs_tempdir_in(temp.path()).unwrap());
        app_core::CoreHost::start_with_services(
            protocol::commands::Limits::default(),
            Some(app_core::services::ServiceConfig {
                gui: false,
                capture: Some(std::path::PathBuf::from(capture)),
                renderer: None,
                directory: services,
                geometry_cache: Default::default(),
                capture_daemon: Default::default(),
                project_directories: Default::default(),
            }),
        )
    } else {
        app_core::CoreHost::start(protocol::commands::Limits::default())
    };
    let core = host.handle();
    let current = request(&core, Method::AppGetState, json!({})).unwrap();
    let job = request(
        &core,
        Method::ProjectOpen,
        json!({"path":root,"expected_current":current["project"]["context"].clone(),"discard_unsaved":true}),
    )
    .unwrap();
    let opened = wait_job(&core, job);
    assert_eq!(opened["state"], "succeeded", "{opened}");
    let project =
        request(&core, Method::AppGetState, json!({})).unwrap()["project"]["context"]["project"]
            .clone();

    let (mut display, updates, gpu_results, gpu_requests) = display_with_gpu_channels(core.clone());
    display.sync_state();
    let update = accept_resource_update(&mut display, &gpu_requests, &gpu_results);
    let protocol::preview_update::PreviewUpdate::InstallBase {
        ids: original_ids,
        frame,
        ..
    } = update
    else {
        panic!("initial synchronization installs prepared resources");
    };
    let original_draws = frame.draws;
    let installed_key = display.project_preview_key.clone().unwrap();
    while updates.try_recv().is_ok() {}
    AnimationDisplay {
        _temp: temp,
        _host: host,
        display,
        updates,
        _gpu_results: gpu_results,
        gpu_requests,
        project,
        timeline_id,
        camera_id,
        original_draws,
        original_ids,
        original_preview_key: installed_key,
    }
}

fn animation_select(animation: &mut AnimationDisplay, timeline: Option<project::AssetId>) {
    let core = animation._host.handle();
    request(
        &core,
        Method::AnimationSelectTimeline,
        json!({"project":animation.project.clone(),"timeline":timeline.map(|id| id.0)}),
    )
    .unwrap();
}

fn animation_seek(animation: &mut AnimationDisplay, time_seconds: f64) {
    let core = animation._host.handle();
    request(
        &core,
        Method::AnimationSeek,
        json!({"project":animation.project.clone(),"time_seconds":time_seconds}),
    )
    .unwrap();
}

fn accept_animation_update(
    animation: &mut AnimationDisplay,
) -> protocol::preview_update::PreviewUpdate {
    let update = accept_resource_update(
        &mut animation.display,
        &animation.gpu_requests,
        &animation._gpu_results,
    );
    publish_animation_render(animation);
    update
}

/// Answer the render that draws the applied pose, as the GPU worker would.
fn publish_animation_render(animation: &mut AnimationDisplay) {
    animation.display.issue_gpu();
    let render = animation
        .gpu_requests
        .try_iter()
        .find_map(|request| match request {
            gpu::GpuRequest::Render { id, key, .. } => Some((id, key)),
            _ => None,
        });
    let Some((id, key)) = render else {
        return;
    };
    animation
        ._gpu_results
        .send(gpu::GpuResult::RenderedOk {
            id,
            key,
            frame: tiny_frame(),
            camera: animation.display.camera,
            samples: None,
        })
        .unwrap();
    animation.display.poll_gpu();
}

#[test]
fn animation_changed_applies_matrix_only_update_to_identical_base_geometry() {
    let mut animation = animation_ready_display();
    let original_meshes = animation
        .display
        .project_geometry
        .as_ref()
        .unwrap()
        .meshes
        .clone();
    let timeline_id = animation.timeline_id;
    animation_select(&mut animation, Some(timeline_id));
    animation_seek(&mut animation, 0.5);
    animation.display.sync_state();

    let update = accept_animation_update(&mut animation);
    let protocol::preview_update::PreviewUpdate::ApplyFrame { ids, frame } = update else {
        panic!("seeking keeps the base and appearance generation");
    };
    assert_eq!(ids.base, animation.original_ids.base);
    assert_eq!(ids.appearance_gen, animation.original_ids.appearance_gen);
    assert_eq!(frame.draws.len(), animation.original_draws.len());
    assert!((frame.draws[0].world_from_object[0][3] - 2.5).abs() < 1e-9);
    assert_eq!(
        animation.display.project_preview_key.as_deref(),
        Some(animation.original_preview_key.as_str())
    );
    assert!(animation.display.project_preview_job.is_none());
    assert_eq!(
        animation.display.project_geometry.as_ref().unwrap().meshes,
        original_meshes
    );
}

#[test]
fn camera_only_animation_does_not_create_preview_jobs_or_mesh_buffers() {
    let mut animation = animation_ready_display_from(
        "LookAt 0 5 15 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" [45]\n\
         Film \"rgb\" \"integer xresolution\" [1920] \"integer yresolution\" [1080]\n\
         WorldBegin\nShape \"sphere\"\n",
    );
    assert!(animation.camera_id.is_some());
    let core = animation._host.handle();
    let edit = |operation: Value| {
        let project = current_reference(&core);
        request(
            &core,
            Method::ProjectApply,
            json!({"project":project,"edits":[{
                "kind":"edit_animation_timeline",
                "timeline":animation.timeline_id,
                "operation":operation,
            }]}),
        )
        .unwrap();
    };
    edit(json!({"kind":"remove_track","binding":"Actor"}));
    edit(json!({"kind":"add_track","binding":"Camera"}));
    for time in [0.0, 1.0] {
        let project = current_reference(&core);
        request(
            &core,
            Method::ProjectApply,
            json!({"project":project,"edits":[{
                "kind":"edit_camera_keys",
                "timeline":animation.timeline_id,
                "binding":"Camera",
                "operation":{"kind":"record","time_seconds":time},
            }]}),
        )
        .unwrap();
    }
    animation.project = current_reference(&core);
    let original_meshes = animation
        .display
        .project_geometry
        .as_ref()
        .unwrap()
        .meshes
        .clone();
    let original_draws = animation
        .display
        .project_geometry
        .as_ref()
        .unwrap()
        .draws
        .clone();
    let timeline_id = animation.timeline_id;
    animation_select(&mut animation, Some(timeline_id));
    animation_seek(&mut animation, 0.5);
    animation.display.sync_state();
    let update = accept_animation_update(&mut animation);
    assert!(matches!(
        update,
        protocol::preview_update::PreviewUpdate::ApplyFrame { .. }
    ));
    assert!(animation.display.project_preview_job.is_none());
    assert_eq!(
        animation.display.project_geometry.as_ref().unwrap().meshes,
        original_meshes
    );
    let draws = &animation.display.project_geometry.as_ref().unwrap().draws;
    assert_eq!(draws.len(), original_draws.len());
    for (current, original) in draws.iter().zip(&original_draws) {
        assert_eq!(current.mesh_id, original.mesh_id);
        assert_eq!(current.world_from_object, original.world_from_object);
    }
}

#[test]
fn animation_seek_then_clear_restores_base_draw_matrix() {
    let mut animation = animation_ready_display();
    let timeline_id = animation.timeline_id;
    animation_select(&mut animation, Some(timeline_id));
    animation_seek(&mut animation, 0.5);
    animation.display.sync_state();
    accept_animation_update(&mut animation);
    assert!(
        (animation.display.project_geometry.as_ref().unwrap().draws[0].world_from_object[0][3]
            - 2.5)
            .abs()
            < 1e-9
    );

    animation_select(&mut animation, None);
    animation.display.sync_state();
    assert!(matches!(
        accept_animation_update(&mut animation),
        protocol::preview_update::PreviewUpdate::ApplyFrame { .. }
    ));
    assert_eq!(
        animation.display.project_geometry.as_ref().unwrap().draws,
        animation.original_draws
    );
    assert!(animation.display.project_preview_job.is_none());
}

#[test]
fn stale_pose_acknowledgement_does_not_publish_the_old_pose() {
    let mut animation = animation_ready_display();
    let timeline_id = animation.timeline_id;
    animation_select(&mut animation, Some(timeline_id));
    animation_seek(&mut animation, 0.5);
    animation.display.sync_state();
    let (key, update) = wait_for_resource_update(&mut animation.display, &animation.gpu_requests);
    let protocol::preview_update::PreviewUpdate::ApplyFrame { ids, .. } = update else {
        panic!("seeking updates a frame");
    };
    animation_seek(&mut animation, 0.75);
    animation.display.sync_state();
    animation
        ._gpu_results
        .send(gpu::GpuResult::PreviewApplied {
            key,
            ids,
            bounds: None,
        })
        .unwrap();
    animation.display.poll_gpu();
    animation.display.issue_gpu();

    assert!(animation.gpu_requests.try_recv().is_err());
    assert!(
        !animation
            .updates
            .try_iter()
            .any(|update| matches!(update, Update::ProjectPreview { .. }))
    );
    assert_eq!(animation.display.animation_time_seconds, 0.75);
    assert!(animation.display.project_preview_job.is_none());
    let update = accept_animation_update(&mut animation);
    let protocol::preview_update::PreviewUpdate::ApplyFrame {
        ids: current,
        frame,
    } = update
    else {
        panic!("a newer seek updates a frame");
    };
    assert_eq!(current.base, ids.base);
    assert!(current.request_id > ids.request_id);
    assert!((frame.draws[0].world_from_object[0][3] - 3.75).abs() < 1e-9);
    assert_eq!(
        animation.display.project_geometry.as_ref().unwrap().draws,
        frame.draws
    );
}

#[test]
fn out_of_date_acknowledgement_retries_once_from_the_worker_request_id() {
    let mut animation = animation_ready_display();
    let timeline = animation.timeline_id;
    animation_select(&mut animation, Some(timeline));
    animation_seek(&mut animation, 0.5);
    animation.display.sync_state();
    let (key, first) = wait_for_resource_update(&mut animation.display, &animation.gpu_requests);
    let confirmed = protocol::preview_update::AppliedIds {
        request_id: first.request_id() + 2,
        ..animation.original_ids
    };
    animation
        ._gpu_results
        .send(gpu::GpuResult::PreviewUpdateFailed {
            key: key.clone(),
            request_id: first.request_id(),
            message: "out of date".into(),
            confirmed: Some(confirmed),
        })
        .unwrap();
    animation.display.poll_gpu();
    assert!(animation.display.project_preview_job.is_none());
    assert_eq!(
        animation.display.project_geometry.as_ref().unwrap().draws,
        animation.original_draws
    );
    let (retry_key, retry) =
        wait_for_resource_update(&mut animation.display, &animation.gpu_requests);
    assert_eq!(retry_key, key);
    assert!(retry.request_id() > confirmed.request_id);
    animation
        ._gpu_results
        .send(gpu::GpuResult::PreviewUpdateFailed {
            key: retry_key,
            request_id: retry.request_id(),
            message: "still out of date".into(),
            confirmed: Some(confirmed),
        })
        .unwrap();
    animation.display.poll_gpu();
    assert!(animation.display.preview_update.is_none());
    assert!(animation.display.project_preview_job.is_some());
}

#[test]
fn latest_animation_pose_is_retried_after_an_install_finishes() {
    let mut animation = animation_ready_display();
    let timeline_id = animation.timeline_id;
    animation_select(&mut animation, Some(timeline_id));
    animation_seek(&mut animation, 0.5);
    animation.display.install_in_flight = true;
    animation.display.sync_state();

    assert!(animation.display.pose_needs_sync);
    assert_eq!(animation.display.animation_time_seconds, 0.5);
    assert!(animation.display.project_preview_job.is_none());
    assert_eq!(animation.display.animation_pose_generation, 2);

    animation.display.install_in_flight = false;
    animation.display.sync_preview_pose();
    accept_animation_update(&mut animation);

    assert!(!animation.display.pose_needs_sync);
    assert!(animation.display.project_preview_job.is_none());
    assert_ne!(
        animation.display.project_geometry.as_ref().unwrap().draws,
        animation.original_draws
    );
}

#[test]
fn playback_starts_after_a_full_rebuild_shows_the_selected_pose() {
    let mut animation = animation_ready_display();
    let core = animation._host.handle();
    let timeline_id = animation.timeline_id;
    animation_select(&mut animation, Some(timeline_id));
    // The update for the pose cannot be used, so the whole package is built.
    animation.display.install_in_flight = true;
    animation.display.sync_state();
    animation.display.install_in_flight = false;
    animation.display.fallback_preview_package();
    let (job_id, _) = animation.display.project_preview_job.clone().unwrap();
    assert_eq!(
        wait_job(&core, json!({"job_id": job_id}))["state"],
        "succeeded"
    );
    animation.display.poll_project_preview();
    let (key, slot) = animation
        .gpu_requests
        .try_iter()
        .find_map(|request| match request {
            gpu::GpuRequest::Install { key, slot, .. } => Some((key, slot)),
            _ => None,
        })
        .expect("the full rebuild installs its package");
    // Building the package moved the pose generation; the display polls it
    // while the GPU worker installs.
    animation.display.poll_animation();
    animation
        ._gpu_results
        .send(gpu::GpuResult::Installed(Box::new(gpu::InstalledData {
            key,
            bindings: BTreeMap::new(),
            bounds: BTreeMap::new(),
            lit_notes: vec![],
            diagnostics: vec![],
            keeps_transform_base: false,
            manifest: scene_parse::read_preview_manifest(&slot).unwrap(),
            slot,
        })))
        .unwrap();
    animation.display.poll_gpu();
    assert!(!animation.display.pose_needs_sync);
    assert!(animation.display.preview_update.is_none());

    assert_eq!(animation_play(&mut animation)["playing"], true);
    publish_animation_render(&mut animation);
    assert_eq!(animation.display.animation_shown_frame, Some(0));
    request_next_playback_frame(&mut animation);
    assert_eq!(animation_core_state(&animation)["frame"], 1);
}

#[test]
fn selected_animation_pose_is_reapplied_after_a_non_transform_preview_rebuild() {
    check_pose_after_preview_edit(false);
}

#[test]
fn material_edit_preserves_animation_pose_and_mesh_content() {
    check_pose_after_preview_edit(true);
}

fn check_pose_after_preview_edit(material_edit: bool) {
    let mut animation = animation_ready_display_from(
        "WorldBegin\nMakeNamedMaterial \"wall\" \"string type\" \"diffuse\" \"rgb reflectance\" [0.25 0.5 0.75]\nNamedMaterial \"wall\"\nShape \"sphere\"\nWorldEnd\n",
    );
    let original = animation.display.project_geometry.clone().unwrap();
    let timeline_id = animation.timeline_id;
    animation_select(&mut animation, Some(timeline_id));
    animation.display.sync_state();
    accept_animation_update(&mut animation);
    animation_seek(&mut animation, 0.5);
    animation.display.sync_state();
    accept_animation_update(&mut animation);
    assert_ne!(
        animation.display.project_geometry.as_ref().unwrap().draws,
        animation.original_draws,
        "the seek should be visible before the edit"
    );

    let shape_id = animation.original_draws[0]
        .entity_id
        .as_ref()
        .expect("preview draw has an entity id")
        .clone();
    let core = animation._host.handle();
    let project =
        request(&core, Method::ProjectGetState, json!({})).unwrap()["context"]["project"].clone();
    let edit = if material_edit {
        let mut pending = vec![String::new()];
        let mut material = None;
        while let Some(folder) = pending.pop() {
            let page = project_contents_page(&core, &project, &folder, 0, 256).unwrap();
            for entry in page["entries"].as_array().unwrap() {
                if entry["kind"] == "folder" {
                    pending.push(entry["location"].as_str().unwrap().to_owned());
                } else if entry["name"] == "wall" {
                    material = Some(entry["id"].clone());
                }
            }
        }
        json!({
            "kind":"set_parameter", "target":{"kind":"resource","id":material.unwrap()},
            "name":"reflectance", "value_type":"rgb",
            "value":{"name":"reflectance","value_type":"rgb","values":{"kind":"floats","value":[0.8,0.2,0.1]}}
        })
    } else {
        json!({
            "kind":"set_parameter", "target":{"kind":"node","id":shape_id},
            "name":"radius", "value_type":"float",
            "value":{"name":"radius","value_type":"float","values":{"kind":"floats","value":[2.0]}}
        })
    };
    request(
        &core,
        Method::ProjectApply,
        json!({"project":project,"edits":[edit]}),
    )
    .unwrap();
    animation.display.sync_state();

    let previous_key = animation.display.project_preview_key.clone();
    let (adopt, update) = wait_for_resource_update(&mut animation.display, &animation.gpu_requests);
    assert!(animation.display.project_preview_job.is_none());
    use protocol::preview_update::PreviewUpdate;
    let (ids, resources, frame) = match update {
        PreviewUpdate::UpdateAppearance {
            ids,
            resources,
            frame,
            ..
        } if material_edit => (ids, resources, frame),
        PreviewUpdate::InstallBase {
            ids,
            resources,
            frame,
            ..
        } if !material_edit => (ids, resources, frame),
        _ => panic!("appearance changes reuse the base and geometry changes install a new one"),
    };
    let base = &resources.manifest;
    if material_edit {
        assert_eq!(base.meshes, original.meshes);
        assert_eq!(frame.draws[0].pick_id, original.draws[0].pick_id);
        assert_ne!(base.materials, original.materials);
    }
    assert_eq!(animation.display.project_preview_key, previous_key);
    animation.display.issue_gpu();
    assert!(animation.gpu_requests.try_recv().is_err());

    animation
        ._gpu_results
        .send(gpu::GpuResult::PreviewApplied {
            key: adopt.clone(),
            ids: protocol::preview_update::AppliedIds {
                request_id: ids.request_id + 1,
                ..ids
            },
            bounds: None,
        })
        .unwrap();
    animation.display.poll_gpu();
    assert_eq!(animation.display.project_preview_key, previous_key);

    animation
        ._gpu_results
        .send(gpu::GpuResult::PreviewApplied {
            key: adopt.clone(),
            ids,
            bounds: None,
        })
        .unwrap();
    animation.display.poll_gpu();
    assert_eq!(
        animation.display.project_preview_key.as_deref(),
        Some(adopt.as_str())
    );
    assert!(!animation.display.pose_needs_sync);
    let posed_x =
        animation.display.project_geometry.as_ref().unwrap().draws[0].world_from_object[0][3];
    assert!((posed_x - base.draws[0].world_from_object[0][3] - 2.5).abs() < 1e-9);

    animation.display.issue_gpu();
    assert!(matches!(
        animation.gpu_requests.try_recv(),
        Ok(gpu::GpuRequest::Render { key, .. }) if key == adopt
    ));
}

#[test]
fn animation_selected_before_initial_sync_waits_for_the_first_install() {
    let mut animation = animation_ready_display();
    let timeline_id = animation.timeline_id;
    animation_select(&mut animation, Some(timeline_id));
    animation_seek(&mut animation, 0.5);
    let (mut fresh, _updates, results, requests) =
        display_with_gpu_channels(animation._host.handle());
    fresh.sync_state();
    let update = accept_resource_update(&mut fresh, &requests, &results);
    let protocol::preview_update::PreviewUpdate::InstallBase { frame, .. } = update else {
        panic!("initial synchronization installs its current pose");
    };
    assert!((frame.draws[0].world_from_object[0][3] - 2.5).abs() < 1e-9);
    assert!(fresh.project_preview_job.is_none());
    assert_eq!(fresh.animation_pose_generation, 2);
}

#[test]
fn scrubbing_a_shape_with_a_static_light_updates_draws_without_installing() {
    let mut animation = animation_ready_display_from(
        "WorldBegin\nLightSource \"point\"\nShape \"sphere\"\nWorldEnd\n",
    );
    let lights = animation
        .display
        .project_geometry
        .as_ref()
        .unwrap()
        .lights
        .clone();
    let timeline_id = animation.timeline_id;
    animation_select(&mut animation, Some(timeline_id));
    animation_seek(&mut animation, 0.5);
    animation.display.sync_state();
    let update = accept_animation_update(&mut animation);
    let protocol::preview_update::PreviewUpdate::ApplyFrame { frame, .. } = update else {
        panic!("seeking reuses resources");
    };
    assert_eq!(frame.lights, lights);
    assert!((frame.draws[0].world_from_object[0][3] - 2.5).abs() < 1e-9);
    assert!(animation.display.project_preview_job.is_none());
}

#[test]
fn light_transform_during_animation_updates_resident_placements() {
    let mut animation = animation_ready_display_from(
        "WorldBegin\nAttributeBegin\nTranslate 1 2 3\nLightSource \"point\"\nAttributeEnd\nShape \"sphere\"\nWorldEnd\n",
    );
    let timeline = animation.timeline_id;
    animation_select(&mut animation, Some(timeline));
    animation_seek(&mut animation, 0.5);
    animation.display.sync_state();
    accept_animation_update(&mut animation);

    let core = animation._host.handle();
    let light = searched_hit(&core, &animation.project, "lightsource");
    let translate = translate_beside(&core, &animation.project, &light);
    request(
        &core,
        Method::ProjectApply,
        json!({"project":animation.project,"edits":[{
            "kind":"set_transform","node_id":translate,
            "value":{"kind":"translate","value":[4.0,2.0,3.0]}
        }]}),
    )
    .unwrap();
    animation.display.sync_state();

    assert!(!animation.display.install_in_flight);
    assert!(animation.display.project_preview_job.is_none());
    let update = accept_animation_update(&mut animation);
    let protocol::preview_update::PreviewUpdate::ApplyFrame { frame, .. } = update else {
        panic!("transform editing keeps the resident resources");
    };
    assert!((frame.draws[0].world_from_object[0][3] - 2.5).abs() < 1e-9);
    assert!((frame.lights[0].world_from_light[3] - 4.0).abs() < 1e-9);
}

/// A seek that lands while a material edit's appearance update is on the
/// GPU: the late acknowledgement publishes nothing, and the next frame
/// carries the new appearance with the latest pose, never the old pose.
#[test]
fn a_seek_during_an_appearance_update_publishes_only_the_latest_pose() {
    let mut animation = animation_ready_display_from(concat!(
        "WorldBegin\n",
        "MakeNamedMaterial \"paint\" \"string type\" [\"diffuse\"] \"rgb reflectance\" [1 0 0]\n",
        "NamedMaterial \"paint\"\nShape \"sphere\"\nWorldEnd\n",
    ));
    let core = animation._host.handle();
    let timeline_id = animation.timeline_id;
    animation_select(&mut animation, Some(timeline_id));
    animation_seek(&mut animation, 0.5);
    animation.display.sync_state();
    accept_animation_update(&mut animation);
    let _ = animation.updates.try_iter().count();

    // The material, found as Contents does, edited through project.apply.
    let mut folders = vec![String::new()];
    let mut paint = None;
    while let Some(folder) = folders.pop() {
        let page = request(
            &core,
            Method::ProjectListContents,
            json!({"project":animation.project.clone(),"folder":folder}),
        )
        .unwrap();
        for entry in page["entries"].as_array().unwrap() {
            if entry["kind"] == "folder" {
                folders.push(entry["location"].as_str().unwrap().to_owned());
            } else if entry["resource_kind"] == "material" {
                paint = Some(entry["id"].clone());
            }
        }
    }
    let edited = request(
        &core,
        Method::ProjectApply,
        json!({"project":animation.project.clone(),"edits":[{
            "kind":"set_parameter","target":{"kind":"resource","id":paint.unwrap()},
            "name":"reflectance","value_type":"rgb",
            "value":{"name":"reflectance","value_type":"rgb","values":{"kind":"floats","value":[0.0,1.0,0.0]}}
        }]}),
    )
    .unwrap();
    animation.project = edited["project"].clone();
    animation.display.sync_state();
    let (key, update) = wait_for_resource_update(&mut animation.display, &animation.gpu_requests);
    let protocol::preview_update::PreviewUpdate::UpdateAppearance { ids, .. } = update else {
        panic!("a material edit updates the appearance");
    };

    // The seek arrives before the GPU acknowledges the appearance update.
    animation_seek(&mut animation, 0.75);
    animation.display.sync_state();
    animation
        ._gpu_results
        .send(gpu::GpuResult::PreviewApplied {
            key,
            ids,
            bounds: None,
        })
        .unwrap();
    animation.display.poll_gpu();
    animation.display.issue_gpu();
    assert!(
        !animation
            .updates
            .try_iter()
            .any(|update| matches!(update, Update::ProjectPreview { .. })),
        "the overtaken update publishes nothing"
    );

    let update = accept_animation_update(&mut animation);
    let protocol::preview_update::PreviewUpdate::ApplyFrame { ids: latest, frame } = update else {
        panic!("the latest seek applies a frame on the new appearance");
    };
    assert_eq!(
        latest.appearance_gen, ids.appearance_gen,
        "the new appearance stays"
    );
    assert!(latest.request_id > ids.request_id);
    assert!(
        (frame.draws[0].world_from_object[0][3] - 3.75).abs() < 1e-9,
        "the latest pose"
    );
    assert!(
        animation
            .updates
            .try_iter()
            .any(|update| matches!(update, Update::ProjectPreview { .. })),
        "the latest frame is published"
    );
}

#[test]
fn sync_reports_the_active_film_aspect_for_the_render_frame() {
    let (_temp, host, _project) = native_project(
        "LookAt 0 0 5 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" [45]\n\
         Film \"rgb\" \"integer xresolution\" [1920] \"integer yresolution\" [1080]\n\
         WorldBegin\nShape \"sphere\"\nWorldEnd\n",
    );
    let core = host.handle();
    let (mut display, updates, _gpu_results, _gpu_requests) =
        display_with_gpu_channels(core.clone());
    display.sync_state();
    let aspect = updates
        .try_iter()
        .find_map(|update| match update {
            Update::FilmAspect(aspect) => Some(aspect),
            _ => None,
        })
        .expect("the project sync reports the film aspect");
    let aspect = aspect.expect("the scene has a film");
    assert!((aspect - 16. / 9.).abs() < 1e-12, "{aspect}");
}

/// Render View has the Film's resolution, and shows what the render frame
/// over the viewport encloses.
#[test]
fn render_view_has_the_film_resolution_and_the_render_frame() {
    let (_temp, host, project) = native_project(
        "LookAt 0 0 5 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" [45]\n\
         Film \"rgb\" \"integer xresolution\" [1920] \"integer yresolution\" [1080]\n\
         WorldBegin\nShape \"sphere\"\nWorldEnd\n",
    );
    let (mut display, _updates) = bare_display(host.handle());
    display.sync_state();
    display.camera.fov_y_degrees = 60.;
    let scene = display.last_project["active_scene"].clone();
    let mut view = |panel, through_camera| {
        display.handle_commands([Command::Resize(panel)]);
        let view = display.film_view(&project, &scene, through_camera).unwrap();
        assert_eq!(view["size"], json!([1920, 1080]));
        view["camera"]["fov_y_degrees"].as_f64().unwrap()
    };
    // A panel wider than the film: the frame has the panel's height.
    assert!((view([1000, 400], false) - 60.).abs() < 1e-9);
    // A square panel: the frame has its width, and 9/16 of its height.
    let narrowed = 2. * (30f64.to_radians().tan() * 9. / 16.).atan().to_degrees();
    assert!((view([800, 800], false) - narrowed).abs() < 1e-9);
    // Through a followed camera the frame has the panel's height in any panel.
    assert!((view([800, 800], true) - 60.).abs() < 1e-9);
}

#[test]
fn follow_drag_commits_one_undoable_matrix_edit_without_changing_fov() {
    let mut animation = animation_ready_display_from(
        "LookAt 0 5 15 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" [45]\n\
         Film \"rgb\" \"integer xresolution\" [1920] \"integer yresolution\" [1080]\n\
         WorldBegin\nShape \"sphere\"\n",
    );
    let camera_id = animation
        .camera_id
        .expect("the imported scene has a camera");
    let core = animation._host.handle();
    let project = current_reference(&core);
    animation.display.handle_commands([Command::FollowCamera {
        project: project.clone(),
        node_id: camera_id.to_string(),
    }]);
    let before = request(
        &core,
        Method::AnimationCamera,
        json!({"project":project,"node":camera_id}),
    )
    .unwrap();

    animation
        .display
        .handle_commands([Command::Orbit(0.3, 0.1)]);
    let project = current_reference(&core);
    animation
        .display
        .handle_commands([Command::AlignFollowCamera {
            project,
            node_id: camera_id.to_string(),
            coordinate_system: project::CoordinateSystem::default(),
        }]);
    let after = request(
        &core,
        Method::AnimationCamera,
        json!({"project":current_reference(&core),"node":camera_id}),
    )
    .unwrap();
    assert_eq!(after["fov_degrees"], before["fov_degrees"]);
    assert_ne!(after["camera_to_world"], before["camera_to_world"]);

    // Exactly one undo returns the camera to its pre-drag pose.
    let project = current_reference(&core);
    request(&core, Method::ProjectUndo, json!({"project":project})).unwrap();
    let undone = request(
        &core,
        Method::AnimationCamera,
        json!({"project":current_reference(&core),"node":camera_id}),
    )
    .unwrap();
    let before_matrix: [f64; 16] =
        serde_json::from_value(before["camera_to_world"].clone()).unwrap();
    let undone_matrix: [f64; 16] =
        serde_json::from_value(undone["camera_to_world"].clone()).unwrap();
    for axis in 0..16 {
        assert!(
            (undone_matrix[axis] - before_matrix[axis]).abs() < 1e-9,
            "{undone_matrix:?} vs {before_matrix:?}"
        );
    }
}

#[test]
fn follow_drag_preserves_the_cameras_rolled_up_vector() {
    let mut animation = animation_ready_display_from(
        "LookAt 0 5 15 0 0 0 1 0 0\nCamera \"perspective\" \"float fov\" [45]\n\
         Film \"rgb\" \"integer xresolution\" [1920] \"integer yresolution\" [1080]\n\
         WorldBegin\nShape \"sphere\"\n",
    );
    let camera_id = animation
        .camera_id
        .expect("the imported scene has a camera");
    let core = animation._host.handle();
    let project = current_reference(&core);
    animation.display.handle_commands([Command::FollowCamera {
        project: project.clone(),
        node_id: camera_id.to_string(),
    }]);
    let before = request(
        &core,
        Method::AnimationCamera,
        json!({"project":project,"node":camera_id}),
    )
    .unwrap();
    let before_matrix: [f64; 16] =
        serde_json::from_value(before["camera_to_world"].clone()).unwrap();
    let before_up = [before_matrix[1], before_matrix[5], before_matrix[9]];
    assert!(
        before_up[0] > 0.9,
        "the followed camera is rolled onto its side: {before_up:?}"
    );

    animation.display.handle_commands([Command::Pan(0.1, 0.05)]);
    let project = current_reference(&core);
    animation
        .display
        .handle_commands([Command::AlignFollowCamera {
            project,
            node_id: camera_id.to_string(),
            coordinate_system: project::CoordinateSystem::default(),
        }]);
    let after = request(
        &core,
        Method::AnimationCamera,
        json!({"project":current_reference(&core),"node":camera_id}),
    )
    .unwrap();
    let after_matrix: [f64; 16] = serde_json::from_value(after["camera_to_world"].clone()).unwrap();
    let after_up = [after_matrix[1], after_matrix[5], after_matrix[9]];
    for axis in 0..3 {
        assert!(
            (after_up[axis] - before_up[axis]).abs() < 1e-9,
            "pan must keep the followed camera's up: {after_up:?} vs {before_up:?}"
        );
    }
}

#[test]
fn following_a_missing_camera_reports_it_lost() {
    let mut animation = animation_ready_display();
    let core = animation._host.handle();
    let project = current_reference(&core);
    animation.display.handle_commands([Command::FollowCamera {
        project,
        node_id: uuid::Uuid::new_v4().to_string(),
    }]);
    assert!(
        animation
            .updates
            .try_iter()
            .any(|update| matches!(update, Update::FollowCameraLost { .. })),
        "a deleted camera ends follow"
    );
}

#[test]
fn follow_camera_frames_the_view_through_the_evaluated_camera() {
    let mut animation = animation_ready_display_from(
        "LookAt 0 5 15 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" [45]\n\
         Film \"rgb\" \"integer xresolution\" [1920] \"integer yresolution\" [1080]\n\
         WorldBegin\nShape \"sphere\"\n",
    );
    let camera_id = animation
        .camera_id
        .expect("the imported scene has a camera");
    let core = animation._host.handle();
    let project = current_reference(&core);
    let expected = request(
        &core,
        Method::AnimationCamera,
        json!({"project":project,"node":camera_id}),
    )
    .unwrap();
    let matrix: [f64; 16] = serde_json::from_value(expected["camera_to_world"].clone()).unwrap();
    animation.display.handle_commands([Command::FollowCamera {
        project,
        node_id: camera_id.to_string(),
    }]);
    let view = animation.display.camera.to_protocol();
    let eye = [matrix[3], matrix[7], matrix[11]];
    for axis in 0..3 {
        assert!(
            (view.eye[axis] - eye[axis]).abs() < 1e-9,
            "{view:?} vs {eye:?}"
        );
    }
    assert!(view.fov_y_degrees > 0.0);
}

// ----------------------------------------------------------------------
// PR 3: display-driven playback.

fn animation_core_state(animation: &AnimationDisplay) -> Value {
    let core = animation._host.handle();
    request(
        &core,
        Method::AnimationState,
        json!({"project":current_reference(&core)}),
    )
    .unwrap()
}

fn animation_play(animation: &mut AnimationDisplay) -> Value {
    let core = animation._host.handle();
    let state = request(
        &core,
        Method::AnimationPlay,
        json!({"project":current_reference(&core)}),
    )
    .unwrap();
    animation
        .display
        .apply_animation_state_value(&state, Instant::now());
    state
}

fn start_animation_playback(animation: &mut AnimationDisplay) {
    let timeline = animation.timeline_id;
    animation_select(animation, Some(timeline));
    let selected = animation_core_state(animation);
    animation
        .display
        .apply_animation_state_value(&selected, Instant::now());
    animation.display.sync_state();
    accept_animation_update(animation);
    let state = animation_play(animation);
    assert_eq!(state["playing"], true);
    assert_eq!(state["frame"], 0);
}

fn request_next_playback_frame(animation: &mut AnimationDisplay) {
    // Put the wall-clock anchor exactly one frame behind the shown frame,
    // so this request asks for the next frame without skipping.
    let fps = animation.display.animation_fps.unwrap_or(24).max(1);
    let shown = animation
        .display
        .animation_shown_frame
        .unwrap_or(animation.display.animation_frame);
    animation.display.animation_play_start_frame = shown;
    animation.display.animation_play_started_at =
        Some(Instant::now() - Duration::from_secs_f64(1.0 / f64::from(fps)));
    animation.display.poll_animation();
}

fn pending_frame_ids(
    update: &protocol::preview_update::PreviewUpdate,
) -> protocol::preview_update::AppliedIds {
    use protocol::preview_update::PreviewUpdate;
    match update {
        PreviewUpdate::InstallBase { ids, .. }
        | PreviewUpdate::UpdateAppearance { ids, .. }
        | PreviewUpdate::ApplyFrame { ids, .. }
        | PreviewUpdate::UpToDate { ids } => *ids,
        PreviewUpdate::Waiting { .. } => panic!("incomplete preview update"),
    }
}

#[test]
fn playback_requests_wall_clock_frames_and_stops_at_the_end() {
    let mut animation = animation_ready_display();
    start_animation_playback(&mut animation);
    for expected in 1..=23u64 {
        request_next_playback_frame(&mut animation);
        let state = animation_core_state(&animation);
        assert_eq!(state["frame"], expected);
        // Reaching the last frame ends a non-looping play run.
        assert_eq!(state["playing"], expected < 23);
        assert_eq!(animation.display.animation_awaiting_frame, Some(expected));
        // Completion is delayed: another poll must not queue a second
        // request while this frame is outstanding.
        request_next_playback_frame(&mut animation);
        assert_eq!(animation_core_state(&animation)["frame"], expected);
        accept_animation_update(&mut animation);
        assert_eq!(animation.display.animation_shown_frame, Some(expected));
    }
    request_next_playback_frame(&mut animation);
    let state = animation_core_state(&animation);
    assert_eq!(state["frame"], 23);
    assert_eq!(state["playing"], false);
}

#[test]
fn playback_skips_to_the_wall_clock_frame_and_counts_dropped_frames() {
    let mut animation = animation_ready_display();
    start_animation_playback(&mut animation);
    while animation.updates.try_recv().is_ok() {}

    // 100 ms at 24 fps is frame 2: frame 1 is skipped.
    animation.display.animation_play_start_frame = 0;
    animation.display.animation_play_started_at = Some(Instant::now() - Duration::from_millis(100));
    animation.display.poll_animation();
    let state = animation_core_state(&animation);
    assert_eq!(state["frame"], 2);
    assert_eq!(state["playing"], true);
    assert_eq!(animation.display.animation_awaiting_frame, Some(2));
    assert_eq!(animation.display.animation_dropped_frames, 1);
    assert!(
        animation
            .updates
            .try_iter()
            .any(|update| matches!(update, Update::AnimationDropped(1))),
        "the dropped count reaches the window"
    );
    accept_animation_update(&mut animation);
    assert_eq!(animation.display.animation_shown_frame, Some(2));

    // 250 ms is frame 6: frames 3, 4 and 5 are skipped.
    animation.display.animation_play_start_frame = 0;
    animation.display.animation_play_started_at = Some(Instant::now() - Duration::from_millis(250));
    animation.display.poll_animation();
    let state = animation_core_state(&animation);
    assert_eq!(state["frame"], 6);
    assert_eq!(animation.display.animation_dropped_frames, 4);
}

#[test]
fn looping_playback_wraps_on_the_wall_clock_and_keeps_the_dropped_count() {
    let mut animation = animation_ready_display();
    start_animation_playback(&mut animation);

    // Reach frame 22 with one request.
    animation.display.animation_play_start_frame = 0;
    animation.display.animation_play_started_at =
        Some(Instant::now() - Duration::from_secs_f64(22.0 / 24.0));
    animation.display.poll_animation();
    assert_eq!(animation_core_state(&animation)["frame"], 22);
    accept_animation_update(&mut animation);
    assert_eq!(animation.display.animation_shown_frame, Some(22));

    let core = animation._host.handle();
    let state = request(
        &core,
        Method::AnimationPlay,
        json!({"project":current_reference(&core),"loop":true}),
    )
    .unwrap();
    animation
        .display
        .apply_animation_state_value(&state, Instant::now());
    let dropped = animation.display.animation_dropped_frames;

    // Two frames later the clock is at absolute frame 24, which wraps to
    // timeline frame 0 and skips frame 23.
    animation.display.animation_play_start_frame = 22;
    animation.display.animation_play_started_at =
        Some(Instant::now() - Duration::from_secs_f64(2.0 / 24.0));
    animation.display.poll_animation();
    let state = animation_core_state(&animation);
    assert_eq!(state["frame"], 0);
    assert_eq!(state["playing"], true);
    assert_eq!(state["looping"], true);
    assert_eq!(animation.display.animation_dropped_frames, dropped + 1);
    assert_eq!(animation.display.animation_play_start_frame, 24);
    accept_animation_update(&mut animation);
    assert_eq!(animation.display.animation_shown_frame, Some(0));

    // The next frame follows from the rebased anchor.
    animation.display.animation_play_started_at =
        Some(Instant::now() - Duration::from_secs_f64(1.0 / 24.0));
    animation.display.poll_animation();
    assert_eq!(animation_core_state(&animation)["frame"], 1);
    assert_eq!(animation.display.animation_dropped_frames, dropped + 1);
}

#[test]
fn disabling_loop_reanchors_playback_to_the_current_frame() {
    let mut animation = animation_ready_display();
    start_animation_playback(&mut animation);

    // Reach frame 22, then wrap once while looping so the absolute anchor
    // sits past the last timeline frame.
    animation.display.animation_play_start_frame = 0;
    animation.display.animation_play_started_at =
        Some(Instant::now() - Duration::from_secs_f64(22.0 / 24.0));
    animation.display.poll_animation();
    assert_eq!(animation_core_state(&animation)["frame"], 22);
    accept_animation_update(&mut animation);
    assert_eq!(animation.display.animation_shown_frame, Some(22));

    let core = animation._host.handle();
    let state = request(
        &core,
        Method::AnimationPlay,
        json!({"project":current_reference(&core),"loop":true}),
    )
    .unwrap();
    animation
        .display
        .apply_animation_state_value(&state, Instant::now());
    animation.display.animation_play_start_frame = 22;
    animation.display.animation_play_started_at =
        Some(Instant::now() - Duration::from_secs_f64(2.0 / 24.0));
    animation.display.poll_animation();
    assert_eq!(animation_core_state(&animation)["frame"], 0);
    accept_animation_update(&mut animation);
    assert_eq!(animation.display.animation_shown_frame, Some(0));
    assert_eq!(animation.display.animation_play_start_frame, 24);

    // The Timeline's Loop toggle sends AnimationPlay without moving the
    // playhead.
    let state = request(
        &core,
        Method::AnimationPlay,
        json!({"project":current_reference(&core),"loop":false}),
    )
    .unwrap();
    animation
        .display
        .apply_animation_state_value(&state, Instant::now());
    assert!(!animation.display.animation_looping);
    assert_eq!(animation.display.animation_play_start_frame, 0);

    // One frame later playback continues with frame 1 instead of
    // clamping the stale absolute anchor to the last frame.
    animation.display.animation_play_started_at =
        Some(Instant::now() - Duration::from_secs_f64(1.0 / 24.0));
    animation.display.poll_animation();
    let state = animation_core_state(&animation);
    assert_eq!(state["frame"], 1);
    assert_eq!(state["playing"], true);
}

#[test]
fn single_frame_playback_reaches_the_stop_transition() {
    let mut animation = animation_ready_display_with_timing(
        "WorldBegin\nShape \"sphere\"\nWorldEnd\n",
        24,
        1.0 / 24.0,
    );
    start_animation_playback(&mut animation);
    assert_eq!(animation.display.animation_fps, Some(24));
    assert_eq!(animation_core_state(&animation)["frame"], 0);

    // The only frame is already shown, but core still has to see the
    // advance that ends a non-looping run.
    request_next_playback_frame(&mut animation);
    let state = animation_core_state(&animation);
    assert_eq!(state["frame"], 0);
    assert_eq!(state["playing"], false);
    assert!(!animation.display.animation_playing);
}

#[test]
fn external_pause_is_observed_while_a_frame_is_outstanding() {
    let mut animation = animation_ready_display();
    start_animation_playback(&mut animation);
    request_next_playback_frame(&mut animation);
    assert_eq!(animation.display.animation_awaiting_frame, Some(1));

    // ctl/MCP pauses without moving the pose generation.
    let core = animation._host.handle();
    let paused = request(
        &core,
        Method::AnimationPause,
        json!({"project":current_reference(&core)}),
    )
    .unwrap();
    assert_eq!(paused["playing"], false);
    assert_eq!(
        paused["pose_generation"],
        json!(animation.display.animation_pose_generation)
    );

    // The bounded state poll must still run while the frame is in flight.
    animation.display.animation_state_due = None;
    animation.display.poll_animation();
    assert!(!animation.display.animation_playing);
    assert_eq!(animation.display.animation_awaiting_frame, None);
}

fn ack_pending_frame(
    animation: &mut AnimationDisplay,
    key: String,
    ids: protocol::preview_update::AppliedIds,
) {
    animation
        ._gpu_results
        .send(gpu::GpuResult::PreviewApplied {
            key,
            ids,
            bounds: None,
        })
        .unwrap();
    animation.display.poll_gpu();
}

#[test]
fn a_seek_during_playback_stops_and_does_not_publish_the_late_frame() {
    let mut animation = animation_ready_display();
    start_animation_playback(&mut animation);
    request_next_playback_frame(&mut animation);
    assert_eq!(animation.display.animation_awaiting_frame, Some(1));
    let (key, update) = wait_for_resource_update(&mut animation.display, &animation.gpu_requests);
    let ids = pending_frame_ids(&update);

    animation_seek(&mut animation, 0.5);
    let state = animation_core_state(&animation);
    animation
        .display
        .apply_animation_state_value(&state, Instant::now());
    animation.display.sync_state();
    while animation.updates.try_recv().is_ok() {}
    ack_pending_frame(&mut animation, key, ids);

    assert!(!animation.display.animation_playing);
    assert_ne!(animation.display.animation_shown_frame, Some(1));
    assert!(
        !animation
            .updates
            .try_iter()
            .any(|update| matches!(update, Update::ProjectPreview { .. }))
    );
    accept_animation_update(&mut animation);
    assert_eq!(animation.display.animation_shown_frame, Some(12));
}

#[test]
fn a_deselect_during_playback_stops_and_does_not_publish_the_late_frame() {
    let mut animation = animation_ready_display();
    start_animation_playback(&mut animation);
    request_next_playback_frame(&mut animation);
    assert_eq!(animation.display.animation_awaiting_frame, Some(1));
    let (key, update) = wait_for_resource_update(&mut animation.display, &animation.gpu_requests);
    let ids = pending_frame_ids(&update);

    animation_select(&mut animation, None);
    let state = animation_core_state(&animation);
    animation
        .display
        .apply_animation_state_value(&state, Instant::now());
    animation.display.sync_state();
    while animation.updates.try_recv().is_ok() {}
    ack_pending_frame(&mut animation, key, ids);

    assert!(!animation.display.animation_playing);
    assert_ne!(animation.display.animation_shown_frame, Some(1));
    assert!(
        !animation
            .updates
            .try_iter()
            .any(|update| matches!(update, Update::ProjectPreview { .. }))
    );
}

#[test]
fn an_edit_during_playback_stops_and_does_not_publish_the_late_frame() {
    let mut animation = animation_ready_display();
    start_animation_playback(&mut animation);
    request_next_playback_frame(&mut animation);
    assert_eq!(animation.display.animation_awaiting_frame, Some(1));
    let (key, update) = wait_for_resource_update(&mut animation.display, &animation.gpu_requests);
    let ids = pending_frame_ids(&update);

    let core = animation._host.handle();
    let project = current_reference(&core);
    request(
        &core,
        Method::ProjectApply,
        json!({"project":project,"edits":[{
            "kind":"edit_animation_timeline",
            "timeline":animation.timeline_id,
            "operation":{"kind":"add_track","binding":"Extra"}
        }]}),
    )
    .unwrap();
    let state = animation_core_state(&animation);
    animation
        .display
        .apply_animation_state_value(&state, Instant::now());
    animation.display.sync_state();
    while animation.updates.try_recv().is_ok() {}
    ack_pending_frame(&mut animation, key, ids);

    assert!(!animation.display.animation_playing);
    assert_ne!(animation.display.animation_shown_frame, Some(1));
    assert!(
        !animation
            .updates
            .try_iter()
            .any(|update| matches!(update, Update::ProjectPreview { .. }))
    );
}

#[test]
fn pose_updates_publish_a_pose_only_preview() {
    let mut animation = animation_ready_display();
    let timeline_id = animation.timeline_id;
    animation_select(&mut animation, Some(timeline_id));
    animation.display.sync_state();
    accept_animation_update(&mut animation);
    while animation.updates.try_recv().is_ok() {}

    animation_seek(&mut animation, 0.5);
    animation.display.sync_state();
    accept_animation_update(&mut animation);

    let updates = animation.updates.try_iter().collect::<Vec<_>>();
    let pose_only = updates.iter().any(|update| {
        matches!(
            update,
            Update::ProjectPreview {
                pose_only: true,
                ..
            }
        )
    });
    assert!(pose_only, "no pose-only ProjectPreview update");
}

#[test]
fn play_waits_for_the_first_displayed_frame_before_advancing() {
    let mut animation = animation_ready_display();
    let timeline = animation.timeline_id;
    animation_select(&mut animation, Some(timeline));
    // The selected pose cannot reach the GPU yet: the initial install is
    // still in flight, so no preview_update_applied has confirmed frame 0.
    animation.display.install_in_flight = true;
    animation.display.sync_state();
    let state = animation_play(&mut animation);
    assert_eq!(state["playing"], true);
    assert!(animation.display.preview_update.is_none());

    request_next_playback_frame(&mut animation);
    assert_eq!(animation_core_state(&animation)["frame"], 0);

    animation.display.install_in_flight = false;
    animation.display.sync_preview_pose();
    accept_animation_update(&mut animation);
    assert_eq!(animation.display.animation_shown_frame, Some(0));
    request_next_playback_frame(&mut animation);
    assert_eq!(animation_core_state(&animation)["frame"], 1);
}

#[test]
fn an_external_advance_updates_the_frame_and_generation_together() {
    let mut animation = animation_ready_display();
    start_animation_playback(&mut animation);
    let core = animation._host.handle();
    let advanced = request(
        &core,
        Method::AnimationAdvance,
        json!({"project":current_reference(&core),"from_frame":0}),
    )
    .unwrap();
    assert_eq!(advanced["frame"], 1);

    // The app-state poll can observe the new generation before the
    // animation-state poll; the display must not start an update tagged
    // with the previous frame.
    animation.display.sync_state();
    accept_animation_update(&mut animation);
    assert_eq!(animation.display.animation_shown_frame, Some(1));

    request_next_playback_frame(&mut animation);
    assert_eq!(animation_core_state(&animation)["frame"], 2);
}

#[test]
fn switching_projects_redelivers_the_new_animation_state() {
    let mut animation = animation_ready_display();
    let timeline = animation.timeline_id;
    animation_select(&mut animation, Some(timeline));
    animation_seek(&mut animation, 0.5);
    animation.display.sync_state();
    let core = animation._host.handle();
    let state = request(&core, Method::ProjectGetState, json!({})).unwrap();
    let path = animation._temp.path().join("other-project");
    let started = request(
        &core,
        Method::ProjectCreate,
        json!({"path":path,"title":"Other",
            "expected_current":state["context"],"discard_unsaved":true}),
    )
    .unwrap();
    assert_eq!(wait_job(&core, started)["state"], "succeeded");
    animation.display.sync_state();
    let switched = animation.display.last_project["context"]["project"].clone();
    while animation.updates.try_recv().is_ok() {}
    // The state sent before the project update was dropped by the window;
    // the next poll must send it again for the new project.
    animation.display.animation_state_due = None;
    animation.display.poll_animation();
    let resent = std::iter::from_fn(|| animation.updates.try_recv().ok()).any(|update| {
        matches!(&update, Update::AnimationState { project, .. }
            if project["project_id"] == switched["project_id"]
                && project["activation"] == switched["activation"])
    });
    assert!(resent, "the new project's animation state was not re-sent");
}

#[test]
fn playback_waits_for_the_render_not_just_the_applied_pose() {
    let mut animation = animation_ready_display();
    start_animation_playback(&mut animation);
    request_next_playback_frame(&mut animation);
    assert_eq!(animation_core_state(&animation)["frame"], 1);
    // The pose reached the GPU, but no render has shown it yet.
    accept_resource_update(
        &mut animation.display,
        &animation.gpu_requests,
        &animation._gpu_results,
    );
    assert_ne!(animation.display.animation_shown_frame, Some(1));
    request_next_playback_frame(&mut animation);
    assert_eq!(animation_core_state(&animation)["frame"], 1);
    publish_animation_render(&mut animation);
    assert_eq!(animation.display.animation_shown_frame, Some(1));
    request_next_playback_frame(&mut animation);
    assert_eq!(animation_core_state(&animation)["frame"], 2);
}

fn follow_capture_view(camera: &Value, scene_view: &Value) -> Value {
    let matrix: [f64; 16] = serde_json::from_value(camera["camera_to_world"].clone()).unwrap();
    let fov = camera["fov_degrees"].as_f64().unwrap();
    let length = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let eye = [matrix[3], matrix[7], matrix[11]];
    let forward =
        [matrix[2], matrix[6], matrix[10]].map(|v| v / length([matrix[2], matrix[6], matrix[10]]));
    let up =
        [matrix[1], matrix[5], matrix[9]].map(|v| v / length([matrix[1], matrix[5], matrix[9]]));
    let target: [f64; 3] = std::array::from_fn(|axis| eye[axis] + forward[axis]);
    let size = scene_view["size"].clone();
    let aspect = size[0].as_f64().unwrap() / size[1].as_f64().unwrap();
    let vertical = protocol::view::camera_fov_y(Some(fov), None, None, Some(aspect));
    let mut view_camera = scene_view["camera"].clone();
    view_camera["eye"] = json!(eye);
    view_camera["target"] = json!(target);
    view_camera["up"] = json!(up);
    view_camera["fov_y_degrees"] = json!(vertical);
    json!({
        "camera": view_camera,
        "size": size,
        "mode": scene_view["mode"],
        "time": scene_view["time"],
    })
}

fn capture_artifact_bytes(core: &app_core::CoreHandle, job: &Value) -> Vec<u8> {
    let artifact = request(
        core,
        Method::ArtifactGet,
        json!({"artifact_id":job["result"]["artifact_id"]}),
    )
    .unwrap();
    std::fs::read(artifact["path"].as_str().unwrap()).unwrap()
}

#[test]
#[ignore = "requires PBRT_UI_CAPTURE and a GPU adapter"]
fn followed_camera_capture_matches_scene_capture_pixels() {
    if std::env::var_os("PBRT_UI_CAPTURE").is_none() {
        eprintln!("skipped: PBRT_UI_CAPTURE is not set");
        return;
    }
    let mut animation = animation_ready_display_from(
        "LookAt 0 5 15 0 0 0 0 1 0\nCamera \"perspective\" \"float fov\" [45]\n\
         Film \"rgb\" \"integer xresolution\" [1920] \"integer yresolution\" [1080]\n\
         WorldBegin\nShape \"sphere\"\n",
    );
    let camera_id = animation
        .camera_id
        .expect("the imported scene has a camera");
    let core = animation._host.handle();
    let edit = |operation: Value| {
        let project = current_reference(&core);
        request(
            &core,
            Method::ProjectApply,
            json!({"project":project,"edits":[{
                "kind":"edit_animation_timeline",
                "timeline":animation.timeline_id,
                "operation":operation,
            }]}),
        )
        .unwrap();
    };
    edit(json!({"kind":"remove_track","binding":"Actor"}));
    edit(json!({"kind":"add_track","binding":"Camera"}));
    for time in [0.0, 1.0] {
        let project = current_reference(&core);
        request(
            &core,
            Method::ProjectApply,
            json!({"project":project,"edits":[{
                "kind":"edit_camera_keys",
                "timeline":animation.timeline_id,
                "binding":"Camera",
                "operation":{"kind":"record","time_seconds":time},
            }]}),
        )
        .unwrap();
    }
    animation.project = current_reference(&core);
    let timeline_id = animation.timeline_id;
    animation_select(&mut animation, Some(timeline_id));
    animation_seek(&mut animation, 0.5);
    let camera = request(
        &core,
        Method::AnimationCamera,
        json!({"project":current_reference(&core),"node":camera_id}),
    )
    .unwrap();
    let scene_job = wait_job(
        &core,
        request(
            &core,
            Method::ProjectCapture,
            json!({"project":current_reference(&core),"camera":"scene"}),
        )
        .unwrap(),
    );
    assert_eq!(scene_job["state"], "succeeded", "{scene_job}");
    let scene_view = scene_job["result"]["view"].clone();
    let view = follow_capture_view(&camera, &scene_view);
    let project = current_reference(&core);
    let stored = request(&core, Method::ProjectGetView, json!({"project":project})).unwrap();
    let set = request(
        &core,
        Method::ProjectSetCamera,
        json!({
            "project":project,
            "expected_view_revision":stored["view_revision"],
            "camera":view["camera"],
        }),
    )
    .unwrap();
    request(
        &core,
        Method::ProjectConfigureView,
        json!({
            "project":project,
            "expected_view_revision":set["view_revision"],
            "size":view["size"],
            "mode":view["mode"],
            "time":view["time"],
        }),
    )
    .unwrap();
    let view_job = wait_job(
        &core,
        request(&core, Method::ProjectCapture, json!({"project":project})).unwrap(),
    );
    assert_eq!(view_job["state"], "succeeded", "{view_job}");
    let scene = image::load_from_memory(&capture_artifact_bytes(&core, &scene_job))
        .unwrap()
        .to_rgba8();
    let view = image::load_from_memory(&capture_artifact_bytes(&core, &view_job))
        .unwrap()
        .to_rgba8();
    assert_eq!(scene.dimensions(), view.dimensions());
    let mut different = 0usize;
    let mut total_error = 0u64;
    for (a, b) in scene.pixels().zip(view.pixels()) {
        let mut pixel_different = false;
        for channel in 0..4 {
            let delta = (i32::from(a[channel]) - i32::from(b[channel])).unsigned_abs();
            total_error += u64::from(delta);
            pixel_different |= delta > 2;
        }
        different += usize::from(pixel_different);
    }
    let pixels = scene.width() as usize * scene.height() as usize;
    assert!(
        different * 100 <= pixels,
        "{different} of {pixels} pixels differ by more than 2"
    );
    assert!(
        total_error as usize <= pixels * 4,
        "mean channel error exceeds 1: {total_error}"
    );
}

#[test]
fn sequence_frame_loads_once_per_job_and_file() {
    let first = json!({
        "job_id":"sequence-a",
        "kind":"render_sequence",
        "last_frame_file":"/tmp/frames/frame_000000.exr"
    });
    let empty = json!({"jobs":[]});
    assert_eq!(
        super::results::sequence_frame_to_show(&first, &empty),
        Some("/tmp/frames/frame_000000.exr")
    );
    // The same job and file is already on screen.
    let shown = json!({"jobs":[first.clone()]});
    assert_eq!(super::results::sequence_frame_to_show(&first, &shown), None);
    // The next published frame of the same job loads.
    let next = json!({
        "job_id":"sequence-a",
        "kind":"render_sequence",
        "last_frame_file":"/tmp/frames/frame_000001.exr"
    });
    assert_eq!(
        super::results::sequence_frame_to_show(&next, &shown),
        Some("/tmp/frames/frame_000001.exr")
    );
    // A new run may reuse the same output path for its first frame.
    let new_job = json!({
        "job_id":"sequence-b",
        "kind":"render_sequence",
        "last_frame_file":"/tmp/frames/frame_000000.exr"
    });
    assert_eq!(
        super::results::sequence_frame_to_show(&new_job, &shown),
        Some("/tmp/frames/frame_000000.exr")
    );
    // No finished frame yet, and ordinary render jobs are not sequences.
    let queued = json!({"job_id":"sequence-a","kind":"render_sequence"});
    assert_eq!(
        super::results::sequence_frame_to_show(&queued, &empty),
        None
    );
    let render = json!({
        "job_id":"render-a",
        "kind":"render",
        "last_frame_file":"/tmp/frames/frame_000000.exr"
    });
    assert_eq!(
        super::results::sequence_frame_to_show(&render, &empty),
        None
    );
}

#[test]
fn sequence_frames_decode_exr_and_png_for_the_render_panel() {
    let exr = format!("{}/fixtures/viewer-hdr.exr", env!("CARGO_MANIFEST_DIR"));
    let (width, height, rgba) = super::results::decode_sequence_frame(&exr).unwrap();
    assert!(width >= 64 && height >= 1);
    assert_eq!(rgba.len(), width as usize * height as usize * 4);
    // The shared Reinhard tone map, as the Image Viewer uses.
    assert_eq!(&rgba[..4], &[0, 124, 231, 255]);

    let png = format!("{}/fixtures/viewer-ldr.png", env!("CARGO_MANIFEST_DIR"));
    let (_, _, rgba) = super::results::decode_sequence_frame(&png).unwrap();
    assert_eq!(&rgba[..4], &[0, 128, 255, 255]);

    assert!(
        super::results::decode_sequence_frame("/tmp/frame_000000.jpg")
            .unwrap_err()
            .contains("Unsupported")
    );
}

#[test]
fn reveal_first_created_selects_the_shallowest_created_node() {
    let mut animation = animation_ready_display_from(
        "WorldBegin\nAttributeBegin\nTranslate 1 0 0\nShape \"sphere\"\nAttributeEnd\n",
    );
    let core = animation._host.handle();
    let project = current_reference(&core);
    let list = |parent: Value| {
        request(
            &core,
            Method::ProjectListNodes,
            json!({"project":project,"parent":parent,"view":"directives","limit":100}),
        )
        .unwrap()["nodes"]
            .as_array()
            .unwrap()
            .clone()
    };
    let world = list(Value::Null)[0]["node_id"].clone();
    let group = list(world)
        .into_iter()
        .find(|node| node["child_count"].as_u64() > Some(0))
        .expect("the attribute block is a group");
    let group_id = group["node_id"].as_str().unwrap().to_owned();
    let child_id = list(json!(group_id))[0]["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    while animation.updates.try_recv().is_ok() {}
    // The inner node is listed first, as an instance drop's Translate is.
    animation.display.follow_apply(
        &json!({"project":project,"created":[
            {"kind":"node","id":child_id},{"kind":"node","id":group_id}]}),
        Follow::RevealFirstCreated {
            parent: "root".into(),
        },
    );
    let selected = animation
        .updates
        .try_iter()
        .find_map(|update| match update {
            Update::Created { node, .. } => Some(node),
            _ => None,
        });
    assert_eq!(selected, Some(group_id));
}

/// In a large scene the Hierarchy still holds the revision from before the
/// edit when it asks for the node that the edit created.
#[test]
fn a_node_asked_for_by_the_previous_revision_is_selected() {
    let mut animation = animation_ready_display_from("WorldBegin\nShape \"sphere\"\n");
    let core = animation._host.handle();
    let old = current_reference(&core);
    let list = |project: &Value, parent: Value| {
        request(
            &core,
            Method::ProjectListNodes,
            json!({"project":project,"parent":parent,"view":"directives","limit":100}),
        )
        .unwrap()["nodes"][0]["node_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let world = list(&old, Value::Null);
    let shape = list(&old, json!(world));
    request(
        &core,
        Method::ProjectApply,
        json!({"project":old,"edits":[{"kind":"rename_node","node_id":shape,"label":"New"}]}),
    )
    .unwrap();
    while animation.updates.try_recv().is_ok() {}
    animation.display.handle_commands([Command::ProjectSelect {
        project: old,
        node_id: shape,
    }]);
    let label = animation
        .updates
        .try_iter()
        .find_map(|update| match update {
            Update::ProjectInspector(details) => Some(details["node"]["label"].clone()),
            _ => None,
        });
    assert_eq!(label, Some(json!("New")));
}
