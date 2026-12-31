//! What stands where on the menu, and what it is called: the order and the words of the menu VODKA has always had
//! (`crates/larp-hle/src/settings/menu/catalog.rs`), for the options this engine has.
use larp_game::settings::Setting;

use super::menu::Look;

/// One of the menu's pages.
pub(super) struct Tab {
    pub(super) name: &'static str,
    pub(super) groups: &'static [Group],
}

pub(super) struct Group {
    pub(super) title: &'static str,
    pub(super) note: Option<&'static str>,
    /// It begins a part of the page, and is there without anything in it.
    pub(super) major: bool,
    pub(super) options: &'static [Entry],
    /// Of `bindings.ini`, by their names there ([`super::controls`]).
    pub(super) controls: &'static [&'static str],
}

/// An option of `settings.ini`.
pub(super) struct Entry {
    pub(super) key: &'static str,
    pub(super) label: &'static str,
    pub(super) about: &'static str,
    slides: bool,
    descending: bool,
    /// Whether it is there, by the values of the others.
    pub(super) there: fn(&dyn Fn(&str) -> f64) -> bool,
}

const fn options(title: &'static str, options: &'static [Entry]) -> Group {
    Group { title, note: None, major: false, options, controls: &[] }
}

const fn controls(title: &'static str, controls: &'static [&'static str]) -> Group {
    Group { title, note: None, major: false, options: &[], controls }
}

const fn row(key: &'static str, label: &'static str, about: &'static str) -> Entry {
    Entry { key, label, about, slides: false, descending: false, there: |_| true }
}

impl Entry {
    const fn when(mut self, there: fn(&dyn Fn(&str) -> f64) -> bool) -> Self {
        self.there = there;
        self
    }

    const fn slider(mut self) -> Self {
        self.slides = true;
        self
    }

    const fn reverse(mut self) -> Self {
        self.descending = true;
        self
    }

    pub(super) fn look(&self, of: &Setting) -> Look {
        match of.choices {
            [a, b] if (a.text, b.text) == ("off", "on") => Look::Switch,
            _ if self.slides => Look::Slider,
            _ => Look::Steps,
        }
    }

    /// The choices from left to right.
    pub(super) fn order(&self, of: &Setting) -> Vec<usize> {
        let mut all: Vec<_> = (0..of.choices.len()).collect();
        all.sort_unstable_by(|&a, &b| of.choices[a].value.total_cmp(&of.choices[b].value));
        if self.descending {
            all.reverse();
        }
        all
    }
}

pub(super) const TABS: [Tab; 5] = [
    Tab { name: "Graphics", groups: &[IMAGE, SMOOTHNESS, DETAIL, EFFECTS, EXPERIMENTAL] },
    Tab { name: "Display", groups: &[SCREEN, BRIGHTNESS, CAMERA, OVERLAYS] },
    Tab { name: "Controls", groups: CONTROLS },
    Tab { name: "Key bindings", groups: BINDINGS },
    Tab { name: "Advanced", groups: &[RENDERING, OVERRIDES, SHADOWS, LIGHTING, WATER, TEXTURES, WORLD] },
];

const CONTROLS: &[Group] = &[
    controls("Mouse", &["AimSensitivity", "StickSensitivity", "InvertY", "WheelWeaponSwitch"]),
    controls("Keyboard", &["SprintMode", "NativeActions", "AutoPadLayout", "Prompts"]),
    controls("Driving", &["KeyboardDriving", "VehicleAutoCenter"]),
];

const BINDINGS: &[Group] = &[
    controls("On foot", &["MoveUp", "MoveDown", "MoveLeft", "MoveRight", "A", "X", "LS", "RS", "Dive", "Sprint"]),
    controls("Combat", &["RT", "LT", "B", "LB", "RB", "QuickThrow", "SwitchShoulder", "Focus"]),
    controls("Vehicles", &["Y", "Handbrake", "Horn", "Headlights", "VehicleAim"]),
    controls("Aircraft", &["AircraftYawLeft", "AircraftYawRight", "AircraftPitchForward", "AircraftPitchBack", "AircraftGear"]),
    controls("Phone and menus", &["DpadRight", "DpadUp", "View", "Menu", "DpadDown", "DpadLeft"]),
    controls("Minigames", &["RightStickMouse", "LookUp", "LookDown", "LookLeft", "LookRight"]),
    controls("Defaults", &[super::controls::RESET]),
];

const OVERRIDES: Group = Group {
    title: "Engine overrides",
    note: Some("Console settings that were never tested on PC. Some do nothing, and some can break the picture."),
    major: true,
    options: &[],
    controls: &[],
};

const IMAGE: Group = options("Image quality", &[
    row("upscaler", "Upscaling",
        "Rebuilds a sharp image from fewer pixels. DLSS is for GeForce RTX cards, XeSS runs on every card. TAAU is \
         the game's own."),
    row("upscaler_mode", "Upscaling mode",
        "Lower modes render fewer pixels for more FPS. Native renders all of them. Dynamic (experimental, XeSS) lowers \
         the size while the game stays below 30 FPS; each change is a short pause.")
        .when(|v| v("upscaler") > 0.0),
    row("upscaler_sharpening", "Sharpness",
        "Raise it for crisper detail. Too high adds bright halos around edges.")
        .slider().when(|v| v("upscaler") > 0.0),
    row("upscaler_sharpener", "Sharpening filter",
        "RCAS looks natural, CAS boosts detail, NIS sharpens edges.")
        .when(|v| v("upscaler") > 0.0 && v("upscaler_sharpening") > 0.0),
    row("ray_reconstruction", "Ray Reconstruction",
        "Uses DLSS to clean up noise in ray-traced reflections and shadows. Uses more VRAM.")
        .when(|v| v("upscaler") == 1.0),
    row("raw_reflections", "Raw reflections",
        "Sharper, fuller reflections, especially on water. Costs some FPS. Needs Ray Reconstruction.")
        .when(|v| v("upscaler") == 1.0 && v("ray_reconstruction") > 0.0),
]);

const SMOOTHNESS: Group = options("Smoothness and response", &[
    row("frame_generation", "Frame generation",
        "Adds frames for smoother motion. It lowers the real frame rate and adds input delay, so controls feel best \
         from 40 real FPS. More than 2x needs a GeForce RTX 50 or an Intel Arc."),
    row("frame_generator", "Frame generation type",
        "What makes the added frames. DLSS needs a GeForce RTX 40 or 50. Both need DLSS or XeSS upscaling too.")
        .when(|v| v("frame_generation") > 0.0),
    row("game_speed", "Game speed",
        "Runs the game's time faster, at any moment. Use it when frame generation leaves the game in slow motion \
         because the real frame rate is low. With Auto speed on this is the most it may use.")
        .slider(),
    row("auto_speed", "Auto speed",
        "Measures how long the game's frames really take and speeds the game up just enough to keep time at its \
         normal pace, up to Game speed."),
    row("reflex", "NVIDIA Reflex",
        "Lowers input delay. Boost also keeps the card at its highest clock. With DLSS frame generation it is \
         always on."),
    row("frame_warp", "Reflex Frame Warp",
        "Shifts each frame to your latest mouse movement just before it reaches the screen, so the camera responds faster. The edges of the screen may stretch.")
        .when(|v| v("upscaler") == 1.0),
    row("frame_warp_reach", "Frame Warp reach",
        "The most the camera can shift in one frame. Above 1.9° the screen edges can blur.")
        .when(|v| v("upscaler") == 1.0 && v("frame_warp") > 0.0),
]);

const DETAIL: Group = options("Detail", &[
    row("texture_detail", "Texture quality",
        "Lower this first if you run out of VRAM. Otherwise it barely changes FPS. Each step down halves the \
         resolution of streamed textures.")
        .reverse(),
    row("texture_sharpness", "Texture sharpness",
        "Sharp keeps fine detail when upscaling. Choose Soft if metal grating or fabric shimmers. Off looks blurrier.")
        .reverse(),
    row("anisotropic_filtering", "16x anisotropic filtering",
        "Keeps roads, floors and walls sharp when seen at a low angle. Off uses the game's own, lower levels."),
    row("full_reflections", "Full-detail reflections",
        "Reflections in water and glass look sharper. Costs some FPS."),
    row("draw_scale", "Draw distance",
        "How far away objects and grass keep their detail. Lowering it raises FPS, most in open areas with a long \
         view. Below 100%, the game also hides more small objects.")
        .slider(),
    row("crowd_density", "Pedestrian density", "Fewer pedestrians take load off the CPU in busy areas.").slider(),
    row("traffic_density", "Traffic density",
        "Fewer moving and parked vehicles take load off the CPU in busy areas.").slider(),
    row("fast_simulation", "Fast simulation",
        "Updates people and traffic that are far away or out of sight less often. Takes load off the CPU in busy areas."),
]);

const EFFECTS: Group = options("Effects", &[
    row("motion_blur", "Motion blur", "Blurs fast movement."),
    row("depth_of_field", "Depth of field", "Blurs whatever is outside the camera's focus, mostly in cutscenes."),
    row("vignette", "Vignette", "Darkens the corners of the screen."),
    row("aim_vignette", "Aim and speed vignette", "Darkens the corners while you aim or drive fast."),
    row("dark_edges", "Dark screen edges",
        "Darkens the borders of the picture. If the edges look blocky with this off, turn it back on."),
    row("heat_haze", "Heat haze", "Shimmer above hot roads and engines."),
]);

/// DLSS 5 is on.
const NEURAL: fn(&dyn Fn(&str) -> f64) -> bool = |v| v("neural_rendering") > 0.0;

const EXPERIMENTAL: Group = options("Experimental", &[
    row("neural_rendering", "Neural Rendering",
        "DLSS 5 lighting for GeForce RTX 50. Needs DLSS upscaling. Uses a lot of GPU power and VRAM. Download the \
         runtimes on the launcher's System page first."),
    row("neural_rendering_scale", "Neural Rendering resolution",
        "Lower values reduce GPU work and soften fine detail. Your display resolution stays the same.")
        .slider().when(NEURAL),
    row("neural_rendering_passes", "Neural Rendering passes",
        "Extra passes cost GPU time and VRAM. Cards with 8 GB or low available memory run at 1x even when you choose 2x \
         or 3x.")
        .when(NEURAL),
    row("neural_rendering_style", "Neural Rendering style",
        "Natural keeps the game's exposure and colours. Standard and cinematic add stronger contrast and shadow darkening.")
        .when(NEURAL),
    row("neural_rendering_strength", "Neural Rendering strength",
        "Blends the neural picture with the game's own picture in linear light. Lower values keep more of the original \
         lighting.")
        .slider().when(NEURAL),
    row("neural_rendering_detail", "Neural Rendering detail",
        "Fine surface detail and micro-contrast added by DLSS 5. Lower values reduce sharpening without lowering resolution.")
        .slider().when(NEURAL),
    row("neural_rendering_local_tone", "Neural Rendering local tone",
        "Local contrast and tone mapping strength applied by DLSS 5 (default 0%).")
        .slider().when(NEURAL),
    row("neural_rendering_skin_detail", "Neural Rendering skin detail",
        "Detail strength on character skin. Auto follows the model.")
        .when(NEURAL),
    row("neural_rendering_auto_mask", "Neural Rendering auto mask",
        "Lets DLSS 5 treat people and what is in front apart from the rest.")
        .when(NEURAL),
    row("neural_rendering_preset", "Neural Rendering preset",
        "Auto lets the driver choose, A is the main model, and B is the lighter, faster model.")
        .when(NEURAL),
]);

const SCREEN: Group = options("Screen", &[
    row("display_mode", "Display mode", "Alt+Enter switches between them while you play."),
    row("resolution", "Resolution",
        "The game sets this once when it starts. Change it in the launcher before you play."),
    row("frame_rate", "Frame rate limit",
        "A steady lower limit can feel smoother than a higher frame rate that jumps around.")
        .slider(),
]);

const BRIGHTNESS: Group = options("Brightness and HDR", &[
    row("gamma", "Gamma", "Higher values look darker.").slider(),
]);

const CAMERA: Group = options("Camera", &[
    row("first_person", "First-person view",
        "Shows your character's view on foot and in vehicles. \
         Requires game version 1.0.2.1."),
    row("first_person_fov", "First-person field of view",
        "How wide the view is, measured horizontally at 16:9. Zoom still works.")
        .slider().when(|v| v("first_person") > 0.0),
]);

const OVERLAYS: Group = options("Overlays", &[
    row("perf_overlay", "Performance overlay",
        "Show only the frame rate, a compact display or detailed performance statistics."),
    row("panel_scale", "Performance overlay size",
        "Size of the performance overlay. Large sizes shrink to fit your screen.").slider(),
    row("panel_position", "Performance overlay position",
        "Choose where on the screen the performance overlay appears."),
    row("menu_scale", "Settings menu size",
        "Resize the settings menu and its text. The menu stays centered.").slider(),
    row("overlay_opacity", "Overlay opacity",
        "Lower values show more of the game behind the performance overlay and settings. Text stays solid.").slider(),
]);

const RENDERING: Group = options("Rendering", &[
    row("taa", "Temporal anti-aliasing",
        "Smooths jagged edges by blending several frames. Set to 0 to turn it off."),
    row("motion_blur_limit", "Motion blur limit", "The longest streak the blur can make.")
        .when(|v| v("motion_blur") > 0.0),
    row("motion_blur_scale", "Motion blur strength", "How strong the blur is.")
        .when(|v| v("motion_blur") > 0.0),
]);

const SHADOWS: Group = options("Shadows and ray tracing", &[
    row("directional_shadow_quality", "Sun shadows", "Quality of the sun's shadows."),
    row("local_shadow_quality", "Local light shadows", "Quality of shadows cast by nearby lights."),
    row("rt_directional_shadows", "Ray-traced sun shadows", "Quality of ray-traced shadows cast by the sun."),
    row("rt_local_shadows", "Ray-traced local shadows", "Quality of ray-traced shadows cast by nearby lights."),
    row("rt_lod_light_shadows", "Ray-traced distant lights",
        "Uses ray tracing for shadows cast by distant lights."),
    row("rt_dynamic_shadows", "Ray-traced moving shadows", "Uses ray tracing for shadows of moving objects."),
    row("bvh_quality", "Ray-tracing detail",
        "Quality of the structures the game uses to trace rays through the scene."),
    row("directional_screen_space_shadow_quality", "On-screen sun shadows",
        "Quality of sun shadows calculated from what is visible on screen."),
    row("world_height_shadow_quality", "Terrain shadows",
        "Quality of shadows calculated from the height of the terrain."),
    row("terrain_shadow_quality", "Ground shadows", "Quality of shadows cast by the ground itself."),
    row("shadow_alpha_shadow_quality", "See-through shadows", "Quality of shadows cast by see-through surfaces."),
    row("shadow_alpha_tinted_shadows", "Tinted shadows", "Lets see-through surfaces tint their shadows."),
    row("shadow_grass_shadows", "Grass shadows", "Quality of shadows cast by grass."),
    row("shadow_long_shadows", "Long shadows", "Lets objects cast long shadows."),
    row("shadow_particle_shadows", "Particle shadows", "Lets particles cast shadows."),
    row("shadow_soft_shadows", "Soft shadows", "Quality of the soft edges of shadows."),
]);

const LIGHTING: Group = options("Lighting and fog", &[
    row("global_illumination_quality", "Global illumination", "Quality of light that bounces off surfaces."),
    row("ambient_lighting_quality", "Ambient light", "Quality of light from all around, and of the shade in corners."),
    row("volumetrics_quality", "Fog and light shafts", "Quality of effects such as fog and shafts of light."),
    row("lighting_quality", "Lighting", "Quality of the lighting in the scene."),
    row("volumetrics_lighting_quality", "Fog lighting",
        "Quality of the lighting in fog and other effects in the air."),
    row("volumetrics_raymarch_quality", "Fog detail", "Quality of the detail in fog, haze and clouds."),
    row("volumetrics_raymarch_resolution_unclamped", "Uncapped fog resolution",
        "Removes the resolution limit when tracing light through fog and similar effects."),
    row("alpha_transmission", "Light through thin surfaces",
        "Quality of light passing through leaves, cloth and other thin surfaces."),
    row("subsurface_scatter_quality", "Light under the skin",
        "Quality of light scattered just below surfaces such as skin."),
    row("lens_flares_screen_res_div_exponent", "Lens flare resolution",
        "Resolution of lens flares as a fraction of the screen size.").reverse(),
    row("scattering_volume_quality", "Sky light", "Quality of light scattered in the sky."),
    row("timecycle_quality", "Time of day",
        "Quality of lighting and other effects that change with the time of day."),
]);

const WATER: Group = options("Water and reflections", &[
    row("water_quality", "Water", "Quality of the water in the scene."),
    row("reflection_quality", "Reflections", "Quality of reflections."),
    row("mirror_quality", "Mirrors", "Quality of reflections in mirrors."),
    row("water_lighting_quality", "Water lighting", "Quality of the lighting on water."),
    row("water_reflection_res_x", "Water reflection width", "Width of the reflection on water, in pixels."),
    row("water_reflection_res_y", "Water reflection height", "Height of the reflection on water, in pixels."),
    row("water_reflection_ssr", "On-screen reflections on water",
        "Uses what is visible on screen to draw reflections on water."),
    row("water_simulation_quality", "Water movement", "Quality of the water simulation."),
    row("water_surface_wave_sim_quality", "Surface waves", "Quality of waves on the surface of the water."),
    row("water_tessellation_quality", "Water surface detail",
        "How finely the game divides the water surface into shapes."),
    row("ssro_sample_count", "Reflection and shading samples",
        "How many samples the game takes from the screen for reflections and shading where light is blocked."),
]);

const TEXTURES: Group = options("Textures and distance", &[
    row("grass_lod", "Grass distance", "How far away grass keeps its detail.").slider(),
    row("lod_scale", "Object distance", "How far away objects keep their detail.").slider(),
    row("tex_lod_scale_global", "Texture distance", "How far away textures keep their detail.").slider(),
    row("tex_lod_scale_mat_high", "High-detail material distance",
        "How far away textures on high-detail materials keep their detail.").slider(),
    row("tex_lod_scale_mat_med", "Medium-detail material distance",
        "How far away textures on medium-detail materials keep their detail.").slider(),
    row("tex_lod_scale_mat_low", "Low-detail material distance",
        "How far away textures on low-detail materials keep their detail.").slider(),
    row("tex_lod_scale_buildings", "Building texture distance",
        "How far away building textures keep their detail.").slider(),
    row("tex_lod_scale_objects", "Object texture distance",
        "How far away object textures keep their detail.").slider(),
    row("tex_lod_scale_hd", "Detailed model texture distance",
        "How far away textures on high-detail models keep their detail.").slider(),
    row("tex_lod_scale_orphan_hd", "Standalone model texture distance",
        "How far away textures keep their detail on high-detail models without a parent model.").slider(),
    row("tex_lod_scale_lod", "Distant model textures",
        "How far away textures on distant models keep their detail.").slider(),
    row("tex_lod_scale_slod1", "Far model textures, level 1",
        "How far away textures keep their detail on the first level of far models.").slider(),
    row("tex_lod_scale_slod2", "Far model textures, level 2",
        "How far away textures keep their detail on the second level of far models.").slider(),
    row("tex_lod_scale_slod3", "Far model textures, level 3",
        "How far away textures keep their detail on the third level of far models.").slider(),
    row("tex_lod_scale_slod4", "Far model textures, level 4",
        "How far away textures keep their detail on the fourth level of far models.").slider(),
    row("texture_quality", "Engine texture quality",
        "No part of the game is known to read this texture quality setting."),
    row("texture_streaming_quality", "Texture streaming",
        "Quality of texture loading as you move through the world."),
    row("max_tex_upgrades_per_frame", "Texture upgrades per frame",
        "How many textures can switch to a higher level of detail in one frame."),
    row("manual_mip_bias", "Texture detail bias",
        "Negative values sharpen textures and positive values soften them.").reverse(),
    row("decoration_resolution_shift", "Decoration texture resolution",
        "Resolution of decoration textures as a fraction of their full size.").reverse(),
    row("small_cull_threshold", "Small object cutoff",
        "Objects smaller than this are hidden, so lower values keep more objects visible.").reverse(),
    row("imposter_quality", "Distant stand-ins", "Quality of the flat images that stand in for distant objects."),
    row("sharpen_intensity", "Engine sharpening",
        "No part of the game is known to read this extra sharpening strength.").slider(),
]);

const WORLD: Group = options("World, vehicles and people", &[
    row("particle_quality", "Particles", "Quality of particles such as smoke, sparks and dust."),
    row("tree_quality", "Trees", "Quality of the trees in the scene."),
    row("vehicle_hd_count", "High-detail vehicles",
        "How many vehicles can appear in high detail at once.").slider(),
    row("vehicle_lod_bias", "Vehicle detail bias", "Adjusts the level of detail the game chooses for vehicles."),
    row("vehicle_max_texture_quality", "Vehicle texture limit", "Highest texture quality allowed for vehicles."),
    row("damage_models_enabled", "Damage models", "Shows damage to vehicles and objects."),
    row("ped_max_texture_quality", "Character texture limit", "Highest texture quality allowed for people."),
    row("ped_prop_max_texture_quality", "Accessory texture limit",
        "Highest texture quality allowed for people's accessories."),
    row("weapon_max_texture_quality", "Weapon texture limit", "Highest texture quality allowed for weapons."),
    row("hair_quality", "Hair", "Quality of people's hair."),
    row("hair_gpu_memory_budget", "Hair memory budget", "How much GPU memory the game sets aside for hair."),
    row("hair_simulation_quality", "Hair movement", "Quality of the hair simulation."),
    row("fur_display_quality", "Fur", "Quality of the fur the game draws."),
    row("tree_tessellation_enabled", "Extra tree geometry",
        "Divides tree surfaces into smaller shapes for finer detail."),
    row("tessellation", "Surface detail", "How finely the game divides surfaces into smaller shapes."),
    row("pom_quality", "Surface depth", "Quality of the depth effect that makes flat textures look uneven."),
    row("decal_quality", "Decals", "Quality of markings applied to surfaces."),
    row("deepsurface_quality", "Snow, mud and sand",
        "Quality of surfaces that change shape, such as snow, mud and sand."),
    row("map_msaa", "Smooth map edges", "Uses multiple samples per pixel to smooth edges on the map."),
    row("vrs_enabled", "Variable-rate shading",
        "Lets the GPU shade different parts of the picture at different levels of detail."),
    row("async_compute_enabled", "Asynchronous compute",
        "Lets the game send calculations to a separate GPU queue."),
    row("transfer_queues_enabled", "Transfer queues", "Lets the game use separate queues for data transfers."),
    row("desired_fps", "Desired frame rate",
        "No part of the game is known to read this second frame rate setting."),
    row("graphics_quality_preset", "Engine graphics preset",
        "No part of the game is known to read this graphics preset number."),
]);

/// A choice as the menu has it.
pub(super) fn text(key: &str, choice: &str) -> String {
    let said = match (key, choice) {
        ("panel_position", "top-left") => "Top left",
        ("panel_position", "top-center") => "Top center",
        ("panel_position", "top-right") => "Top right",
        ("panel_position", "bottom-left") => "Bottom left",
        ("panel_position", "bottom-center") => "Bottom center",
        ("panel_position", "bottom-right") => "Bottom right",
        ("upscaler", "off") => "TAAU",
        ("texture_detail", "1 level down") => "Half",
        ("texture_detail", "2 levels down") => "Quarter",
        ("decoration_resolution_shift" | "lens_flares_screen_res_div_exponent", shift) => match shift {
            "0" => "Full",
            "1" => "Half",
            "2" => "Quarter",
            "3" => "1/8",
            "4" => "1/16",
            _ => shift,
        },
        ("resolution", size) => return size.replace('x', "\u{d7}"),
        ("first_person_fov", degrees) if degrees.parse::<f64>().is_ok() => return format!("{degrees}\u{b0}"),
        (_, "dlss") => "DLSS",
        (_, "fsr") => "FSR",
        (_, "xess") => "XeSS",
        (_, word) => {
            let mut letters = word.chars();
            return letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect());
        }
    };
    said.into()
}
