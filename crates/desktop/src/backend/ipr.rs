//! Display adapter phase; state stays owned by Display.
use super::*;
impl Display {
    /// Size for IPR and the shared view: the Scene viewport's
    /// aspect at a 1280-pixel long side, whatever the panel's pixels.
    pub(super) fn render_size(&self) -> [u32; 2] {
        let [width, height] = self.size.map(|side| f64::from(side.max(1)));
        let scale = 1280. / width.max(height);
        [
            ((width * scale).round() as u32).max(1),
            ((height * scale).round() as u32).max(1),
        ]
    }
    /// The view Render View draws: the viewport's camera at the Film's
    /// resolution, showing what the render frame encloses (`film_frame`).
    pub(super) fn film_view(
        &self,
        project: &Value,
        scene: &Value,
        through_camera: bool,
    ) -> Result<Value, String> {
        let scene = scene.as_str().ok_or("Open a scene to render its view")?;
        let size = film_resolution(&self.core, project, scene)?;
        let mut camera = self.camera.to_protocol();
        let panel = f64::from(self.size[0].max(1)) / f64::from(self.size[1].max(1));
        let height = panel * size[1] / size[0];
        if !through_camera && height < 1. {
            let half = (camera.fov_y_degrees.to_radians() / 2.).tan();
            camera.fov_y_degrees = 2. * (half * height).atan().to_degrees();
        }
        Ok(json!({
            "camera":camera,"size":size.map(|side| side as u32),"mode":"solid","time":0.0,
        }))
    }
    pub(super) fn arm_ipr_submit(&mut self) {
        let due = Instant::now() + Duration::from_millis(300);
        self.ipr_due = Some(due);
        // Camera edits also feed the project's shared native view after the
        // same debounce, so CLI/MCP captures frame the desktop's view.
        if self.last_project["context"]["project"].is_object() {
            self.view_due = Some(due);
        }
    }

    /// Push the live GUI view onto the shared native view when camera edits
    /// settle. The desktop's own picks, renders and IPR keeps pushing their
    /// exact explicit view; the shared copy serves external callers.
    pub(super) fn poll_view_sync(&mut self) {
        let Some(due) = self.view_due else {
            self.watch_shared_view();
            return;
        };
        if Instant::now() < due {
            return;
        }
        self.view_due = None;
        let project = self.last_project["context"]["project"].clone();
        if !project.is_object() || self.project_geometry.is_none() {
            return;
        }
        let Ok(current) = request(
            &self.core,
            Method::ProjectGetView,
            json!({"project":project}),
        ) else {
            return;
        };
        let camera = match serde_json::to_value(self.camera.to_protocol()) {
            Ok(camera) => camera,
            Err(_) => return,
        };
        let mode_changed = self.adopt_external_mode(&current);
        if self.adopt_external_camera(&current, &camera) {
            return;
        }
        let shared = &current["view"]["camera"];
        if current["view"].is_null() || *shared != camera {
            let written = request(
                &self.core,
                Method::ProjectSetCamera,
                json!({"project":project,"expected_view_revision":current["view_revision"],"camera":camera}),
            );
            if let Ok(written) = written {
                self.synced_camera = Some(camera);
                // The first camera write seeds a Solid view. Treat that
                // mode as our own write so the GUI can publish its choice.
                self.synced_mode = shared_preview_mode(&written);
            }
            // On a stale revision another client raced us; the next tick
            // refetches and adopts its camera.
            self.view_due = Some(Instant::now());
            return;
        }
        self.synced_camera = Some(camera);
        if mode_changed {
            return;
        }
        if current["view"]["size"] != json!(self.render_size())
            || current["view"]["mode"] != json!(self.mode)
        {
            match request(
                &self.core,
                Method::ProjectConfigureView,
                json!({"project":project,"expected_view_revision":current["view_revision"],"size":self.render_size(),"mode":self.mode}),
            ) {
                Ok(_) => self.synced_mode = Some(self.mode),
                Err(_) => self.view_due = Some(Instant::now()),
            }
        }
    }

    /// Read-only look at the shared view while nothing here moved: the app
    /// state carries no view revision, so poll for camera or mode changes
    /// from other clients without pushing the desktop's view back.
    fn watch_shared_view(&mut self) {
        let now = Instant::now();
        match self.view_watch_due {
            Some(due) if now < due => return,
            None => {
                self.view_watch_due = Some(now + Duration::from_millis(500));
                return;
            }
            Some(_) => self.view_watch_due = Some(now + Duration::from_millis(500)),
        }
        let project = self.last_project["context"]["project"].clone();
        if !project.is_object() || self.project_geometry.is_none() {
            return;
        }
        let (Ok(current), Ok(camera)) = (
            request(
                &self.core,
                Method::ProjectGetView,
                json!({"project":project}),
            ),
            serde_json::to_value(self.camera.to_protocol()),
        ) else {
            return;
        };
        self.adopt_external_camera(&current, &camera);
        self.adopt_external_mode(&current);
    }

    fn adopt_external_mode(&mut self, current: &Value) -> bool {
        let Some(mode) = shared_preview_mode(current) else {
            return false;
        };
        if self.synced_mode.replace(mode) == Some(mode) || self.mode == mode {
            return false;
        }
        self.set_mode(mode);
        true
    }

    /// Take the shared camera when another client set it: it differs from the
    /// camera this display last wrote or adopted. Cameras are compared, not
    /// revisions, because size and mode changes also bump the revision.
    fn adopt_external_camera(&mut self, current: &Value, camera: &Value) -> bool {
        let shared = &current["view"]["camera"];
        if !self
            .synced_camera
            .as_ref()
            .is_some_and(|synced| synced != shared)
            || shared == camera
        {
            return false;
        }
        let Ok(wire_camera) = serde_json::from_value::<protocol::view::Camera>(shared.clone())
        else {
            return false;
        };
        let mut adopted = ViewerCamera::from_protocol(wire_camera);
        adopted.mirror = self.scene_mirror();
        self.camera = adopted;
        self.synced_camera = Some(shared.clone());
        self.dirty = true;
        // Re-render IPR from the new camera, but do not schedule a view write:
        // that would push this window's size and mode over the caller's.
        self.ipr_due = Some(Instant::now() + Duration::from_millis(300));
        true
    }
    pub(super) fn poll_ipr_submit(&mut self) {
        let Some(due) = self.ipr_due else { return };
        if Instant::now() < due {
            return;
        }
        self.ipr_due = None;
        let project = &self.last_project["context"]["project"];
        let enabled = self.last_state["ipr"]["enabled"] == true;
        if !enabled || !project.is_object() || self.project_geometry.is_none() {
            return;
        }
        let view = json!({
            "camera":serde_json::to_value(self.camera.to_protocol()).unwrap_or(Value::Null),
            "size":self.render_size(),"mode":"solid","time":0.0,
        });
        if let Err(error) = request(
            &self.core,
            Method::RenderIprSubmit,
            json!({"project":project,"view":view}),
        ) {
            let _ = self
                .tx
                .send(Update::Status(format!("IPR preview: {error}")));
        }
    }
}

fn shared_preview_mode(response: &Value) -> Option<DisplayMode> {
    serde_json::from_value(response["view"]["mode"].clone()).ok()
}
