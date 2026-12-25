use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct EngineDirs {
    pub app_data_dir: PathBuf,
    pub default_projects_dir: PathBuf,
    pub resource_dirs: Vec<PathBuf>,
}

impl EngineDirs {
    pub fn detect() -> Self {
        let home = home_dir().unwrap_or_else(|| PathBuf::from("."));
        #[cfg(target_os = "macos")]
        let app_data_dir = home
            .join("Library")
            .join("Application Support")
            .join("com.velocitystudio.app");
        #[cfg(target_os = "windows")]
        let app_data_dir = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"))
            .join("VelocityStudio");
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let app_data_dir = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local").join("share"))
            .join("velocity-studio");

        let default_projects_dir = home.join("Movies").join("Velocity Studio");
        let mut resource_dirs = Vec::new();
        if let Ok(exe) = std::env::current_exe()
            && let Some(exe_dir) = exe.parent()
        {
            resource_dirs.push(exe_dir.join("../Resources/resources"));
            resource_dirs.push(exe_dir.join("../Resources"));
            resource_dirs.push(exe_dir.join("resources"));
            resource_dirs.push(exe_dir.to_path_buf());
        }
        let workspace_res =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../apps/vel-gpui/resources");
        resource_dirs.push(workspace_res);

        Self {
            app_data_dir,
            default_projects_dir,
            resource_dirs,
        }
    }

    pub fn for_root(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref().to_path_buf();
        Self {
            app_data_dir: root.join("app_data"),
            default_projects_dir: root.join("projects"),
            resource_dirs: vec![root.join("resources")],
        }
    }

    pub fn preferences_path(&self) -> PathBuf {
        self.app_data_dir.join("preferences.json")
    }

    pub fn layout_path(&self) -> PathBuf {
        self.app_data_dir.join("panel_layout.json")
    }

    pub fn session_file_path(&self) -> PathBuf {
        self.app_data_dir.join("active_session.json")
    }

    pub fn default_autosave_bundle_path(&self) -> PathBuf {
        self.app_data_dir.join("Autosave").join("Untitled.vproj")
    }

    pub fn demo_bundle_path(&self) -> PathBuf {
        self.app_data_dir
            .join("Demos")
            .join("Velocity_Showcase.vproj")
    }

    pub fn models_dir(&self) -> PathBuf {
        self.app_data_dir.join("models")
    }

    pub fn resolve_rife_model_path(&self) -> Option<PathBuf> {
        let user_model = self.models_dir().join("rife_v4.onnx");
        if user_model.is_file() {
            return Some(user_model);
        }
        for dir in &self.resource_dirs {
            for rel in ["models/rife_v4.onnx", "rife_v4.onnx"] {
                let candidate = dir.join(rel);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}
