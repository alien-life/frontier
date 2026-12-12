//! The start screen's values, remembered between starts (settings.json; nothing secret in it).

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Resolution {
    P720,
    P1080,
    P1440,
    P2160,
}

impl Resolution {
    pub const ALL: [Resolution; 4] = [Resolution::P720, Resolution::P1080, Resolution::P1440, Resolution::P2160];
    pub fn label(self) -> &'static str {
        match self {
            Resolution::P720 => "720p",
            Resolution::P1080 => "1080p",
            Resolution::P1440 => "1440p",
            Resolution::P2160 => "4K",
        }
    }
    /// Xenia's draw resolution scale for native rendering (tools/render_opts.sh: 1080p and 1440p = 2x, 4K = 3x).
    pub fn scale(self) -> u32 {
        match self {
            Resolution::P720 => 1,
            Resolution::P1080 | Resolution::P1440 => 2,
            Resolution::P2160 => 3,
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Resolution::P720 => "The game's own resolution. Lightest on the GPU.",
            Resolution::P1080 => "Renders at 2x (2560x1440 internally). A mid-range GPU.",
            Resolution::P1440 => "Renders at 2x, shown at 1440p. A mid-range GPU.",
            Resolution::P2160 => "Renders at 3x. A fast GPU.",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Upscale {
    /// Xenia draws at the scale above.
    Native,
    /// The game draws 720p, AMD FSR 1.0 upscales it (slower machines).
    Fsr,
}

/// The draw resolution scale this GPU holds, as Xenia reported it (its VRAM clamp, XeniaDestiny SP2): asked `requested`, drew at
/// `used` because `vram_mb` is less than the `need_mb` of the asked scale. Remembered so the Resolution card can say it before
/// the next start.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
#[serde(default)]
pub struct ScaleCap {
    pub requested: u32,
    pub used: u32,
    pub vram_mb: u64,
    pub need_mb: u64,
    pub gpu: String,
}

impl ScaleCap {
    /// The player-facing line, e.g. "On this GPU (NVIDIA GeForce RTX 3070 Laptop GPU, 8 GB) 4K draws at 2x, not 3x: 3x needs about
    /// 10 GB of video memory."
    pub fn note(&self) -> String {
        let gb = |mb: u64| format!("{:.0}", mb as f64 / 1024.0);
        let gpu = if self.gpu.is_empty() { String::new() } else { format!("{}, ", self.gpu) };
        format!(
            "On this GPU ({gpu}{} GB) the game draws at {}x, not {}x: {}x needs about {} GB of video memory. The picture is still shown at your resolution.",
            gb(self.vram_mb),
            self.used,
            self.requested,
            self.requested,
            gb(self.need_mb)
        )
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    pub gamertag: String,
    pub resolution: Resolution,
    pub upscale: Upscale,
    pub fullscreen: bool,
    pub vsync: bool,
    pub fov: u32,
    pub audio: bool,
    /// -1 = Xenia's choice (the first suitable GPU, high-performance preferred on hybrid laptops).
    pub gpu: i32,
    pub extra_args: String,
    /// Draw on without waiting for shaders still compiling (a brief pop-in instead of a hitch; Xenia --vulkan_pipeline_wait_ms).
    pub smooth_shaders: bool,
    pub last_disc: Option<String>,
    pub remember_device: bool,
    /// Xenia's last VRAM clamp of the draw scale on this machine (None = the asked scale was drawn).
    pub scale_cap: Option<ScaleCap>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            gamertag: String::new(),
            resolution: Resolution::P720,
            upscale: Upscale::Native,
            fullscreen: false,
            vsync: true,
            fov: 105,
            audio: true,
            gpu: -1,
            extra_args: String::new(),
            smooth_shaders: true,
            last_disc: None,
            remember_device: true,
            scale_cap: None,
        }
    }
}

impl Settings {
    pub fn load(path: &std::path::Path) -> Settings {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save(&self, path: &std::path::Path) {
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            let _ = crate::paths::write_atomic(path, &b, false);
        }
    }
}

/// The website's gamertag rule (website/src/lib/accounts.ts): 1-15 of letters, digits, space . _ -, starting with a letter or
/// digit. The launcher also refuses a trailing space.
pub fn gamertag_ok(t: &str) -> bool {
    let n = t.chars().count();
    (1..=15).contains(&n)
        && t.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && !t.ends_with(' ')
        && t.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-'))
}

#[cfg(test)]
mod tests {
    #[test]
    fn gamertags() {
        use super::gamertag_ok as ok;
        assert!(ok("testplayer1") && ok("A b.c_d-e") && ok("x"));
        assert!(!ok("") && !ok(" lead") && !ok("trail ") && !ok("sixteen_chars_xx") && !ok("bad!"));
    }
}
