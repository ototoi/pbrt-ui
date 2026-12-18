//! Command handling within the single CoreState owner.
use super::*;
impl CoreState {
    pub(super) fn handle_render(&mut self, request: &Request) -> Result<Value, ErrorPayload> {
        match request.method {
            Method::RenderGetSettings => {
                let _: EmptyParams = params(request)?;
                Ok(
                    json!({"settings":self.settings,"settings_revision":self.settings_revision.to_string()}),
                )
            }
            Method::RenderSetSettings => {
                let p: SetRenderSettingsParams = params(request)?;
                revision(
                    &p.expected_settings_revision,
                    self.settings_revision,
                    "settings",
                )?;
                check_settings(&p.settings)?;
                self.settings = p.settings;
                self.settings_revision += 1;
                if let Some(path) = &self.settings_file
                    && let Err(error) = save_settings(path, &self.settings)
                {
                    eprintln!(
                        "pbrt-ui: could not save render settings to {}: {error}",
                        path.display()
                    );
                }
                let result = json!({"settings":self.settings,"settings_revision":self.settings_revision.to_string()});
                self.emit("settings.changed", None, None, result.clone());
                Ok(result)
            }
            _ => unreachable!("command routed to the wrong handler"),
        }
    }

    /// Persist render settings in `path`, starting from what it holds. A
    /// missing, malformed or out-of-limits file leaves the defaults.
    pub fn use_settings_file(&mut self, path: std::path::PathBuf) {
        if let Some(settings) = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<RenderSettings>(&bytes).ok())
            .filter(|settings| check_settings(settings).is_ok())
        {
            self.settings = settings;
        }
        self.settings_file = Some(path);
    }
}

fn check_settings(settings: &RenderSettings) -> Result<(), ErrorPayload> {
    if settings.max_depth.is_some() {
        return Err(invalid(
            "Max depth is configured by the scene Integrator; the render.settings max_depth override is deprecated",
        ));
    }
    if settings
        .samples_per_pixel
        .is_some_and(|n| n == 0 || n > 1_048_576)
        || settings.threads.is_some_and(|n| n == 0 || n > 1024)
        || settings
            .lit_supersample
            .is_some_and(|n| n == 0 || n > protocol::jobs::MAX_SUPERSAMPLE)
    {
        return Err(invalid("render settings exceed limits"));
    }
    Ok(())
}

/// Write through a temporary file and rename, like `recent.json`.
fn save_settings(path: &std::path::Path, settings: &RenderSettings) -> std::io::Result<()> {
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(
        &temporary,
        serde_json::to_vec_pretty(settings).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn request(method: Method, params: Value) -> Request {
        Request {
            protocol: protocol::PROTOCOL_VERSION.into(),
            request_id: Uuid::new_v4().to_string(),
            method,
            params,
        }
    }

    #[test]
    fn render_settings_persist_in_the_settings_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("pbrt-ui/render-settings.json");
        let mut core = CoreState::new(Limits::default());
        core.use_settings_file(path.clone());
        core.handle(request(
            Method::RenderSetSettings,
            json!({"expected_settings_revision":"0","settings":{
                "samples_per_pixel":64,"threads":null,"gpu":true,"max_depth":null
            }}),
        ))
        .result
        .unwrap();

        let mut restarted = CoreState::new(Limits::default());
        restarted.use_settings_file(path.clone());
        assert!(restarted.settings.gpu);
        assert_eq!(restarted.settings.samples_per_pixel, Some(64));

        for bad in [&b"not json"[..], br#"{"samples_per_pixel":0,"gpu":true}"#] {
            std::fs::write(&path, bad).unwrap();
            let mut fresh = CoreState::new(Limits::default());
            fresh.use_settings_file(path.clone());
            assert!(!fresh.settings.gpu);
        }
    }

    #[test]
    fn lit_supersample_accepts_one_to_four() {
        let mut core = CoreState::new(Limits::default());
        for (factor, ok) in [(0, false), (1, true), (4, true), (5, false)] {
            let response = core.handle(request(
                Method::RenderSetSettings,
                json!({"expected_settings_revision":core.settings_revision.to_string(),"settings":{
                    "samples_per_pixel":null,"threads":null,"max_depth":null,"lit_supersample":factor
                }}),
            ));
            assert_eq!(response.result.is_some(), ok, "{factor}");
        }
    }

    #[test]
    fn final_render_settings_accept_samples_and_threads_but_reject_depth() {
        let mut core = CoreState::new(Limits::default());
        let response = core.handle(request(
            Method::RenderSetSettings,
            json!({"expected_settings_revision":"0","settings":{
                "samples_per_pixel":8,"threads":null,"max_depth":null
            }}),
        ));
        let settings = response.result.unwrap()["settings"].clone();
        assert_eq!(settings["samples_per_pixel"], 8);
        let response = core.handle(request(
            Method::RenderSetSettings,
            json!({"expected_settings_revision":"1","settings":{
                "samples_per_pixel":null,"threads":null,"max_depth":4
            }}),
        ));
        assert!(response.error.unwrap().message.contains("Integrator"));
        for samples in [0, 1_048_577] {
            let response = core.handle(request(
                Method::RenderSetSettings,
                json!({"expected_settings_revision":"1","settings":{
                    "samples_per_pixel":samples,"threads":null,"max_depth":null
                }}),
            ));
            assert!(response.error.unwrap().message.contains("limits"));
        }
        let response = core.handle(request(
            Method::RenderSetSettings,
            json!({"expected_settings_revision":"1","settings":{
                "samples_per_pixel":null,"threads":6,"gpu":true,"max_depth":null
            }}),
        ));
        let settings = response.result.unwrap()["settings"].clone();
        assert_eq!(settings["samples_per_pixel"], Value::Null);
        assert_eq!(settings["threads"], 6);
        assert_eq!(settings["gpu"], true);
        assert_eq!(settings["max_depth"], Value::Null);
    }
}
