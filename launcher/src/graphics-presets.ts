import { t } from './i18n'
import { flushSettingWrites, forkDefaultProfile, saveConfig } from './persistence'
import { dlssFgStackState, isIntelGpu, isNvidiaGpu, settingValue } from './render'
import { state } from './state'
import type { LaunchOptions, Values } from './types'
import { views } from './views'

export type GraphicsPreset = {
  launch: Partial<LaunchOptions>
  settings: Values
}

const profiles = [
  { id: 'potato', label: 'Potato', mode: 'ultra performance', draw: '20%', density: '40%',
    hint: 'For steady FPS above all. Blurry image, simpler shadows, lighting, water, and hair, and distant objects disappear early.' },
  { id: 'max-fps', label: 'Max FPS', mode: 'performance', draw: '50%', density: '40%',
    hint: 'Highest FPS for 8 GB GPUs. Softer image.' },
  { id: 'performance', label: 'Performance', mode: 'balanced', draw: '70%', density: '50%',
    hint: 'Smooth FPS with clean visuals.' },
  { id: 'balanced', label: 'Balanced', mode: 'quality', draw: '80%', density: '75%',
    hint: 'Best mix of sharpness and FPS.' },
  { id: 'quality', label: 'Quality', mode: 'quality', draw: '100%', density: '100%',
    hint: 'Full draw distance, crowds, and sharp upscaling.' },
]

// What PengVIn's Handheld preset (868b0c8, GPL-3.0-or-later) lowers below Series S.
// Its grass distance of 0.5 is left out: 20% draw distance already makes it less.
const potatoDetail: Values = {
  ambient_lighting_quality: 'low',
  directional_shadow_quality: 'low',
  hair_quality: 'low',
  lighting_quality: 'low',
  mirror_quality: 'low',
  particle_quality: 'low',
  subsurface_scatter_quality: 'low',
  alpha_transmission: 'low',
  decal_quality: 'medium',
  deepsurface_quality: 'low',
  fur_display_quality: 'low',
  pom_quality: 'low',
  rt_dynamic_shadows: 'off',
  scattering_volume_quality: 'low',
  shadow_soft_shadows: 'low',
  terrain_shadow_quality: 'low',
  volumetrics_raymarch_quality: 'low',
  water_lighting_quality: 'low',
  water_reflection_res_x: '256',
  water_reflection_res_y: '128',
  water_reflection_ssr: 'off',
  water_simulation_quality: 'low',
  water_surface_wave_sim_quality: 'low',
}

// Detail overrides adapted on 2026-12-17 from recompdev/tequila v0.3.0
// (49973e7, GPL-3.0) and larp-more-better v0.6.3 (GPL-3.0-or-later).
// Only the console selector owns these detail overrides.
const proDetail: Values = {
  bvh_quality: 'ultra',
  rt_directional_shadows: 'low',
  rt_lod_light_shadows: 'on',
  rt_dynamic_shadows: 'on',
  global_illumination_quality: 'high',
  reflection_quality: 'ultra',
  full_reflections: 'on',
  mirror_quality: 'high',
  directional_shadow_quality: 'high',
  local_shadow_quality: 'high',
  shadow_soft_shadows: 'high',
  directional_screen_space_shadow_quality: '2',
  lighting_quality: 'high',
  particle_quality: 'high',
  subsurface_scatter_quality: 'high',
  tessellation: 'high',
  texture_quality: 'high',
  volumetrics_quality: 'high',
  water_quality: 'high',
  async_compute_enabled: 'on',
  damage_models_enabled: 'on',
  decal_quality: 'high',
  decoration_resolution_shift: '0',
  deepsurface_quality: 'high',
  fur_display_quality: 'high',
  hair_gpu_memory_budget: 'high',
  hair_simulation_quality: 'high',
  texture_streaming_quality: 'high',
  ped_max_texture_quality: 'ultra',
  ped_prop_max_texture_quality: 'ultra',
  pom_quality: 'high',
  shadow_alpha_shadow_quality: 'high',
  shadow_alpha_tinted_shadows: 'on',
  shadow_grass_shadows: 'high',
  shadow_long_shadows: 'on',
  shadow_particle_shadows: 'on',
  tree_tessellation_enabled: 'off',
  vehicle_max_texture_quality: 'ultra',
  vehicle_hd_count: '2',
  volumetrics_lighting_quality: 'medium',
  volumetrics_raymarch_resolution_unclamped: 'on',
  water_lighting_quality: 'high',
  water_simulation_quality: 'high',
  water_surface_wave_sim_quality: 'high',
  weapon_max_texture_quality: 'high',
  map_msaa: 'on',
  vrs_enabled: 'off',
  timecycle_quality: 'medium',
}

// Previous 0.9.0 Pro values so existing Pro profiles keep generation-specific
// ownership without flagging unchanged settings or clearing manual upgrades.
const legacyProDetail: Values = Object.fromEntries(
  Object.entries({
    ...proDetail,
    reflection_quality: 'high',
    volumetrics_quality: 'medium',
    texture_streaming_quality: 'medium',
    ped_max_texture_quality: 'high',
    ped_prop_max_texture_quality: 'high',
    weapon_max_texture_quality: 'medium',
    vrs_enabled: 'on',
  }).filter(([key]) => key !== 'full_reflections'),
)

function currentProTracked(): boolean {
  return beforePro != null
    && beforePro.profile === state.config.activeProfile
    && beforePro.dataDir === state.config.paths?.dataDir
}

function detailScore(detail: Values): number {
  return Object.entries(detail).filter(([key, value]) => settingValue(key) === value).length
}

function activeProDetail(): Values | undefined {
  if (state.config.launch.console !== 'series-x') return undefined
  // Pro is stored as Series X plus overrides, with no separate profile ID.
  // A majority distinguishes a customized Pro from isolated Series X tweaks.
  const current = detailScore(proDetail)
  if (currentProTracked()) {
    return current > Object.keys(proDetail).length / 2 ? proDetail : undefined
  }
  const legacy = detailScore(legacyProDetail)
  if (legacy > current && legacy > Object.keys(legacyProDetail).length / 2) {
    return legacyProDetail
  }
  return current > Object.keys(proDetail).length / 2 ? proDetail : undefined
}

// As for Pro, a majority tells an edited Potato from single low settings.
function activePotatoDetail(): Values | undefined {
  return detailScore(potatoDetail) > Object.keys(potatoDetail).length / 2 ? potatoDetail : undefined
}

export function activeConsoleProfile() {
  if (state.config.launch.console !== 'series-x') return 'series-s'
  return activeProDetail() ? 'ps5-pro' : 'series-x'
}

export function consoleProfileEdit(id: string): GraphicsPreset {
  const pro = id === 'ps5-pro'
  const owned = pro ? proDetail : activeProDetail()
  if (!owned) {
    return { launch: { console: id }, settings: {} }
  }
  const nvidia = isNvidiaGpu()
  const dlss = nvidia && ['default', 'dlss'].includes(settingValue('upscaler'))
  const settings: Values = {
    ...owned,
    ray_reconstruction: nvidia ? 'on' : 'default',
    reflex: nvidia ? 'boost' : 'default',
  }
  if (!pro) {
    for (const [key, value] of Object.entries(settings)) {
      if (settingValue(key) !== value) delete settings[key]
      else settings[key] = key === 'reflex' && dlss ? 'on' : 'default'
    }
  }
  return { launch: { console: pro ? 'series-x' : id }, settings }
}

export function presetOverrides() {
  const pins = state.config.linux?.pins
  return (['upscaler', 'upscaler_mode', 'frame_generation'] as const).filter(key => pins?.[key])
}

export function smartFrameGeneration(enabled = true): GraphicsPreset {
  // Keep the saved unlocker preference for the next DLSS launch.
  if (!enabled) return { launch: {}, settings: { frame_generation: 'default' } }
  // 4x is the most Intel's library makes on Arc as it is shipped.
  if (isIntelGpu()) return { launch: { useMfgUnlocker: false }, settings: { frame_generator: 'xess', frame_generation: '4x' } }
  const multiplier = state.config.linux?.pins.frame_generation ?? '2x'
  const { provider, streamlineReady, mfgReady } = dlssFgStackState(multiplier, 'dlss')
  // Never trade away the player's neural rendering preference in an automatic preset.
  const unlock = provider === 'unlocker' && streamlineReady && mfgReady && settingValue('neural_rendering') !== 'on'
  const dlss = streamlineReady && (provider === 'native' || provider === 'int8' || unlock)
  return {
    launch: { useMfgUnlocker: unlock },
    settings: { frame_generator: dlss ? 'dlss' : 'fsr', frame_generation: '2x' },
  }
}

export function graphicsPresets() {
  const nvidia = isNvidiaGpu()
  const intel = isIntelGpu()
  const fg = smartFrameGeneration()
  const pins = presetOverrides()
  // The other tiers take back what Potato lowered, and nothing the player set.
  const lowered = Object.keys(activePotatoDetail() ?? {}).filter(key => settingValue(key) === potatoDetail[key])
  const restored = Object.fromEntries(lowered.map(key => [key, potatoReplaced()[key] ?? 'default']))
  return profiles.map(profile => {
    const settings: Values = {
      ...(profile.id === 'potato' ? potatoDetail : restored),
      ...fg.settings,
      upscaler: nvidia ? 'dlss' : intel ? 'xess' : 'fsr', upscaler_mode: profile.mode,
      // On an Arc G3 a coarser level gave no FPS (measured), only blur.
      texture_detail: ['potato', 'max-fps'].includes(profile.id) && !intel ? '1 level down' : 'full',
      draw_scale: profile.draw, lod_scale: 'default',
      crowd_density: profile.density, traffic_density: profile.density,
    }
    for (const key of pins) delete settings[key]
    return { ...profile, launch: fg.launch, settings }
  })
}

// Frame generation is independently adjustable and runtime availability can change.
export function matchesPreset({ settings }: GraphicsPreset): boolean {
  return !state.hardwarePending &&
    Object.entries(settings).every(([key, value]) =>
      key === 'frame_generation' || key === 'frame_generator' || settingValue(key) === value)
}

export function needsMoreVram(id: string): boolean {
  const bytes = state.hardware?.vramBytes
  return id === 'ps5-pro' && bytes != null && bytes > 0 && bytes < 11.5 * 2 ** 30
}

export function applyPreset({ launch, settings }: GraphicsPreset, label?: string): void {
  if (Object.keys(launch).length) {
    Object.assign(state.config.launch, launch)
    void saveConfig(Object.keys(settings).length ? undefined : label).catch(() => undefined) // saveConfig reports the error.
  }
  void applyPresetSettings(settings, label)
}

export function applyPresetSettings(settings: Values, label?: string): Promise<void> {
  if (!Object.keys(settings).length) return Promise.resolve()
  for (const [key, value] of Object.entries(settings)) {
    state.pendingSettingWrites[key] = value
    if (value === 'default') delete state.values[key]
    else state.values[key] = value
  }
  return flushSettingWrites(label)
}

let historyEntry: { profile: string; dataDir: string; id?: string; undo?: GraphicsPreset } | undefined

export function clearPresetHistory(): void {
  historyEntry = undefined
}

export function presetHistory(currentId?: string) {
  if (currentId && state.settingsLoaded) {
    const { activeProfile: profile, paths: { dataDir } } = state.config
    if (historyEntry?.profile !== profile || historyEntry?.dataDir !== dataDir) {
      historyEntry = { profile, dataDir, id: currentId }
    } else historyEntry.id = currentId
  }
  if (historyEntry?.profile === state.config.activeProfile && historyEntry?.dataDir === state.config.paths.dataDir) {
    return historyEntry
  }
}

// Capture only keys owned by that action, including missing INI overrides.
export function presetUndo(edit: GraphicsPreset): GraphicsPreset {
  const launch = state.config.launch
  return {
    launch: Object.fromEntries(Object.keys(edit.launch).map(key => [key, launch[key as keyof LaunchOptions]])),
    settings: Object.fromEntries(Object.keys(edit.settings).map(key => [key, settingValue(key, 'saved')])),
  }
}

// Keep the original custom mix across tier changes and launcher restarts.
// The immediate Undo action still belongs to the most recent edit.
const sessionMixes = new Map<string, string>()

function mixKey(): string {
  const { activeProfile, paths } = state.config
  return 'vodka.custom-preset.v1:' + JSON.stringify([paths.dataDir, activeProfile])
}

function rememberCustom(undo: GraphicsPreset): void {
  const key = mixKey()
  const snapshot = JSON.stringify(undo)
  try {
    localStorage.setItem(key, snapshot)
    sessionMixes.delete(key)
  } catch {
    // Storage may be disabled. Keep restoration available during this session.
    sessionMixes.set(key, snapshot)
  }
}

export function customPreset(): GraphicsPreset | undefined {
  const key = mixKey()
  try {
    const saved = JSON.parse(sessionMixes.get(key) ?? localStorage.getItem(key) ?? 'null')
    if (typeof saved?.launch?.useMfgUnlocker !== 'boolean' || !saved.settings) return
    // Only restore keys still owned by a tier, excluding current Linux pins.
    const settings: Values = {}
    for (const name of Object.keys({ ...potatoDetail, ...graphicsPresets()[0].settings })) {
      if (!Object.hasOwn(saved.settings, name) && ['upscaler', 'upscaler_mode', 'frame_generation'].includes(name)) continue
      // A mix saved under another tier says nothing of Potato's details.
      if (!Object.hasOwn(saved.settings, name) && name in potatoDetail) {
        if (activePotatoDetail() && settingValue(name) === potatoDetail[name]) settings[name] = potatoReplaced()[name] ?? 'default'
        continue
      }
      const value = saved.settings[name]
      if (typeof value !== 'string' || !value || /[\r\n\0]/.test(value)) return
      settings[name] = value
    }
    return { launch: { useMfgUnlocker: saved.launch.useMfgUnlocker }, settings }
  } catch {
    return undefined
  }
}

export function applyWithUndo(edit: GraphicsPreset, label: string, tier?: string): void {
  if (state.hardwarePending || !state.settingsLoaded || state.editingProfile) return
  const undo = presetUndo(edit)
  const id = tier ?? presetHistory()?.id ?? graphicsPresets().find(matchesPreset)?.id
  const leavingCustom = tier && !graphicsPresets().some(matchesPreset)
  if (state.config.activeProfile === 'Default') forkDefaultProfile()
  if (leavingCustom) rememberCustom(undo)
  historyEntry = { profile: state.config.activeProfile, dataDir: state.config.paths.dataDir, id, undo }
  applyPreset(edit, label)
  views.refreshSettingsViewPreservingFocus()
}

// The saved values the console row's Pro replaced, given back once when the row leaves Pro.
// Only keys still at their Pro value use them.
let beforePro: { profile: string; dataDir: string; settings: Values } | undefined

// The same for the details Potato lowered.
let beforePotato: typeof beforePro

function potatoReplaced(): Values {
  const { activeProfile, paths: { dataDir } } = state.config
  return beforePotato?.profile === activeProfile && beforePotato.dataDir === dataDir ? beforePotato.settings : {}
}

export function applyConsoleProfile(id: string): void {
  if (!['series-s', 'series-x', 'ps5-pro'].includes(id)) return
  if (state.hardwarePending || !state.settingsLoaded || state.editingProfile) return
  const edit = consoleProfileEdit(id)
  const entering = id === 'ps5-pro' && activeConsoleProfile() !== 'ps5-pro'
  const replaced = entering ? presetUndo(edit).settings : undefined
  const { activeProfile, paths: { dataDir } } = state.config
  if (id !== 'ps5-pro' && beforePro?.profile === activeProfile && beforePro.dataDir === dataDir) {
    // Only keys still at their Pro value are in the edit; edits made under Pro stay.
    for (const key of Object.keys(edit.settings)) {
      const value = beforePro.settings[key]
      if (value && value !== 'default') edit.settings[key] = value
    }
    // Once: no control returns to Pro after the row leaves it, so later values would be stale.
    beforePro = undefined
  }
  applyWithUndo(edit, t('Console profile'))
  // After the edit, which may have forked the Default profile.
  if (replaced) beforePro = { profile: state.config.activeProfile, dataDir: state.config.paths.dataDir, settings: replaced }
}

export function applyGraphicsPreset(id: string): void {
  if (id === 'custom') {
    const saved = customPreset()
    if (saved && graphicsPresets().some(matchesPreset)) applyWithUndo(saved, t('Custom'))
    return
  }
  const preset = graphicsPresets().find(item => item.id === id)
  if (!preset) return
  const replaced = id === 'potato' && !activePotatoDetail()
    ? Object.fromEntries(Object.keys(potatoDetail).map(key => [key, settingValue(key, 'saved')])) : undefined
  applyWithUndo(preset, t(preset.label), id)
  // After the edit, which may have forked the Default profile.
  if (replaced) beforePotato = { profile: state.config.activeProfile, dataDir: state.config.paths.dataDir, settings: replaced }
}

export function undoGraphicsPreset(): void {
  const entry = presetHistory()
  if (!entry?.undo || state.editingProfile) return
  for (const key of presetOverrides()) delete entry.undo.settings[key]
  applyPreset(entry.undo, t('Undo'))
  entry.undo = undefined
  views.refreshSettingsViewPreservingFocus()
}

export function experimentalOverrides(): string[] {
  // A Pro profile can have extra overrides. Keep its curated detail intact.
  const owned = { ...activeProDetail(), ...activePotatoDetail() }
  return [...state.definitions.values()]
    .filter(({ advanced, key }) => advanced && settingValue(key) !== 'default' && settingValue(key) !== owned[key])
    .map(def => def.key)
}

export function resetExperimental(): void {
  const settings = Object.fromEntries(experimentalOverrides().map(key => [key, 'default']))
  applyPreset({ launch: {}, settings }, t('Reset'))
  views.refreshSettingsViewPreservingFocus()
}
