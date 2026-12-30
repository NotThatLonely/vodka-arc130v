import assert from 'node:assert/strict'
import { createContext, Script } from 'node:vm'
import test from 'node:test'
import ts from 'typescript'
import { launcherScript, statements } from './launcher-source.mjs'
import { launchFields, fovSlider, friendlyDescriptions, hdrSliderFields, percentageKeys, segmentedTitleControls, titleSwitchOff } from '../src/controls.ts'
import { bindingKeyId, shortcutConflict } from '../src/pages/settings/bindings.ts'
import { settingCopy } from '../src/pages/settings/copy.ts'
import { vendor } from '../src/runtimePlan.ts'

// Evaluate the real launcher handlers without booting Tauri (same pattern as rollback.test.mjs).
const names = [
  'saveTitleSetting', 'formatChoiceLabel', 'settingValue', 'frameGenerationOptions', 'isNvidiaGpu', 'isIntelGpu',
  'detectHardware', 'compactGpuName', 'getFieldDimState', 'renderTitleSettingRow', 'isAutoDefault', 'defaultChoiceLabel', 'refreshSettings',
  'formatSliderReadout', 'selectedFrameGenProvider', 'frameGenProvider', 'launchHook', 'selectedLaunchHook', 'unlockerRelevant', 'warnNeuralRendering', 'neuralRenderingWarning',
  'saveSegmentedSetting', 'setLaunchOptionValue', 'decorateRow',
]
const variables = ['TITLE_CASE']
const launcherState = statements.find(node => ts.isClassDeclaration(node) && node.name.text === 'LauncherState')
const pending = launcherState.members.find(member => member.name.text === 'hardwarePending')
assert.equal(pending.initializer.kind, ts.SyntaxKind.TrueKeyword)
const parts = statements.filter(node =>
  (ts.isFunctionDeclaration(node) && names.includes(node.name?.text)) ||
  (ts.isVariableStatement(node) && variables.includes(node.declarationList.declarations[0].name.getText())))
assert.equal(parts.length, names.length + variables.length)
const script = new Script(launcherScript(parts.map(node => node.getText().replace(/^export /, '')).join('\n')), { filename: 'launcher:settings' })

function launcher(hardware, saved) {
  const state = {
    values: { ...saved }, pendingSettingWrites: {}, settingsRequest: 0, settingFlushTimer: undefined,
    definitions: new Map([
      ['frame_generation', { key: 'frame_generation', label: 'Frame generation' }], ['frame_generator', { key: 'frame_generator', label: 'Frame generator' }],
      ['hdr', { label: 'HDR' }], ['display_mode', { label: 'Display mode' }], ['texture_detail', { label: 'Texture detail' }],
    ]),
    bindingKeyId, shortcutConflict, settingCopy, friendlyDescriptions, hdrSliderFields, segmentedTitleControls, titleSwitchOff, t: text => text, flashes: [],
    vendor, hardware, hardwarePending: true,
    flushSettingWrites(message) {
      state.flashes.push(message)
      state.batch = { ...state.pendingSettingWrites }
      state.pendingSettingWrites = {}
    },
    window: {
      clearTimeout() { state.timer = undefined },
      setTimeout(callback) { state.timer = callback },
    },
  }
  script.runInContext(createContext(state))
  return state
}

test('the overlay can still take F5 through F8, including the default first-person key', () => {
  for (const key of ['f5', 'f6', 'f7', 'f8']) {
    const app = launcher(undefined, {})
    app.saveTitleSetting('panel_key', key)
    assert.deepEqual(app.batch, { panel_key: key })
    assert.equal(shortcutConflict(app.values, key), true)
  }
  assert.equal(shortcutConflict({ panel_key: 'f7' }, 'f7', 'first_person_key'), false)
})

test('reset restores a shortcut even if an action now uses its default key', () => {
  const app = launcher(undefined, { panel_key: 'f12', first_person_key: 'off' })
  app.bindingsState = { keys: { MoveUp: ['0x78'], MoveDown: ['F7'] } }
  for (const [key, defaultDetail] of [['panel_key', 'f9'], ['first_person_key', 'f7']]) {
    app.definitions.set(key, { key, defaultDetail })
    app.saveTitleSetting(key, 'default')
    assert.deepEqual(app.batch, { [key]: 'default' })
    assert.equal(app.values[key], undefined)
  }
})

test('the camera hint advertises F7 only while it switches views', () => {
  const app = launcher(undefined, {})
  Object.assign(app, {
    config: { launch: {} }, icons: {}, tx: String, esc: String, percentageKeys,
    displayChoice: app.settingValue, isTitleModified: () => false, renderSwitch: () => '',
  })
  const render = () => app.renderTitleSettingRow({ key: 'first_person', label: 'First-person view' })
  assert.match(render(), /F7/)
  app.values.panel_key = 'f7'
  assert.doesNotMatch(render(), /F7/)
  app.values = { first_person_key: 'off' }
  assert.doesNotMatch(render(), /F7/)
})

const intel = { vendorId: 0x8086 }, amd = { vendorId: 0x1002 }, nvidia = { vendorId: 0x10de }

test('DLSS model selectors follow RR without losing the SR fallback', () => {
  const app = launcher(nvidia, { upscaler: 'dlss', ray_reconstruction: 'on' })
  app.config = { launch: { dlssPreset: 'K', rrPreset: 'F' } }
  const locked = key => app.getFieldDimState(key).disabled
  for (const up of ['dlss', 'default', 'off', 'fsr', 'xess']) {
    app.values.upscaler = up
    const available = ['dlss', 'default', 'fsr'].includes(up)
    for (const rr of ['on', 'off', 'default']) {
      app.values.ray_reconstruction = rr
      assert.equal(locked('dlssPreset'), !available || rr === 'on')
      assert.equal(locked('rrPreset'), !available || rr !== 'on')
    }
  }
  app.hardware = amd
  app.values.upscaler = 'default'
  app.values.ray_reconstruction = 'on'
  assert.ok(locked('rrPreset') && locked('dlssPreset'))
  assert.deepEqual(app.config.launch, { dlssPreset: 'K', rrPreset: 'F' })
})

test('the per-row reset shortcut cannot clear a locked DLSS choice', () => {
  const app = launcher(nvidia, { upscaler: 'dlss', ray_reconstruction: 'on' })
  for (const key of ['dlssPreset', 'rrPreset']) {
    const revert = { disabled: true }
    const row = { querySelector: () => ({ querySelector: () => revert }) }
    app.decorateRow(row, key)
    assert.equal(revert.disabled, true)
  }
})

test('DLSS model choices match NGX 310.9.16', () => {
  const options = key => Object.fromEntries(launchFields.find(field => field.key === key).choices)
  assert.deepEqual(options('rrPreset'), {
    auto: 'Auto', F: 'F · Transformer Gen 2', E: 'E · Transformer Gen 1', D: 'D · Transformer Gen 1', default: 'NVIDIA default',
  })
  assert.deepEqual(options('dlssPreset'), {
    default: 'Auto', M: 'M · Transformer Gen 2', L: 'L · Transformer Gen 2', K: 'K · Transformer Gen 1', J: 'J · Transformer Gen 1',
  })
})

function detecting(tab, saved) {
  const app = launcher(undefined, saved)
  const probe = Promise.withResolvers()
  Object.assign(app, {
    tab, probe, config: { paths: { dataDir: 'A' }, launch: {} }, savingCount: 0,
    invoke(command) { assert.equal(command, 'hardware_info'); return probe.promise },
    refreshDisplays: async () => {}, updateChrome() {}, updateFactsBar() {}, el() {},
    updateQuickGraphics() { app.drawSettingsTabContent() },
    drawSettingsTabContent() { app.html = app.renderTitleSettingRow(app.definitions.get('frame_generator')) + app.renderTitleSettingRow(app.definitions.get('frame_generation')) },
    renderSegmentedHtml(_kind, key, _current, _options, disabled) {
      return key.startsWith('frame_gen') ? key + (disabled ? '-disabled' : '-enabled') : ''
    },
    icons: {}, friendlyDescriptions: {}, esc: String, tx: String, isTitleModified: () => true,
    percentageKeys: new Set(), displayChoice: app.settingValue, renderResolutionSelectHtml: () => '', renderUpscalerModeSelectHtml: () => '',
    consoleField: { label: 'Console profile', description: '' }, renderConsoleProfileControl: () => '',
    renderPresetRow: () => '', runtimeNote: () => '', renderFitHint: () => '',
  })
  if (tab === 'Play') app.updateQuickGraphics()
  else app.drawSettingsTabContent()
  app.done = app.detectHardware()
  return app
}

test('Graphics controls wait for GPU detection before accepting Auto or reset, then save once', async () => {
  for (const [tab, gpu, amount] of [['Play', amd, '3x'], ['Settings', intel, '4x']]) {
    const app = detecting(tab, { frame_generator: 'xess', frame_generation: amount })
    assert.match(app.html, /frame_generator-disabled/)
    if (tab === 'Settings') assert.match(app.html, /data-revert-key="frame_generator"[^>]* disabled>/)
    app.probe.resolve(gpu)
    await app.done
    assert.match(app.html, tab === 'Play' ? /frame_generation-enabled/ : /frame_generator-enabled/)
    assert.doesNotMatch(app.html, /data-revert-key="frame_generator"[^>]* disabled>/)
    assert.equal(app.settingValue('frame_generation'), amount)
    assert.equal(app.flashes.length, 0)
    app.saveTitleSetting('frame_generator', 'default')
    // Auto is XeSS on Intel and keeps the multiplier; FSR on AMD makes 2x only.
    assert.deepEqual(app.batch, { frame_generator: 'default', ...(gpu === amd && { frame_generation: '2x' }) })
    assert.equal(app.flashes.length, 1)
  }
})

test('NVIDIA, unknown and failed probes unlock Auto without rewriting high multipliers', async () => {
  for (const gpu of [nvidia, { gpu: null }, undefined]) {
    const app = detecting('Play', { frame_generator: 'xess', frame_generation: '4x' })
    if (gpu) {
      app.probe.resolve(gpu)
      await app.done
    } else {
      app.probe.reject(new Error('GPU unavailable'))
      await assert.rejects(app.done, /GPU unavailable/)
      assert.equal(app.compactGpuName(undefined), 'No GPU reported')
    }
    assert.match(app.html, /frame_generation-enabled/)
    assert.equal(app.flashes.length, 0)
    app.saveTitleSetting('frame_generator', 'default')
    assert.deepEqual(app.batch, { frame_generator: 'default' })
    assert.equal(app.settingValue('frame_generation'), '4x')
  }
})

test('probe completion cannot edit an Auto profile loaded during startup or undo a later Off choice', async () => {
  const app = detecting('Settings', { frame_generator: 'xess', frame_generation: '3x' })
  app.config.paths.dataDir = 'B'
  app.values = { frame_generation: '4x' }
  app.probe.resolve(amd)
  await app.done
  assert.deepEqual(app.values, { frame_generation: '4x' })
  assert.equal(app.flashes.length, 0)

  const off = detecting('Play', { frame_generation: '4x' })
  off.saveTitleSetting('frame_generation', 'default')
  off.probe.resolve(intel)
  await off.done
  assert.match(off.html, /frame_generation-enabled/)
  assert.deepEqual(off.batch, { frame_generation: 'default' })
  assert.equal(off.flashes.length, 1)
})

test('a debounced edit invalidates an older read and keeps its timer when detection settles', async () => {
  const app = detecting('Play', { frame_generation: '3x' })
  const read = Promise.withResolvers()
  app.invoke = command => {
    if (command === 'load_vram_observed') return Promise.resolve(null)
    assert.equal(command, 'load_settings')
    return read.promise
  }
  const loading = app.refreshSettings()
  app.saveTitleSetting('gamma', '15', undefined, 180)
  read.resolve({ gamma: '1', frame_generation: '4x' })
  app.probe.resolve(amd)
  await Promise.all([loading, app.done])
  assert.deepEqual(app.values, { gamma: '15', frame_generation: '3x' })
  assert.equal(app.flashes.length, 0)
  app.timer()
  assert.deepEqual(app.batch, { gamma: '15' })
})

test('on Intel, Auto, DLSS and FSR are XeSS, and the saved choice stays as it is', () => {
  for (const saved of [undefined, 'dlss', 'fsr', 'xess']) {
    const app = launcher(intel, { ...(saved && { upscaler: saved, frame_generator: saved }), frame_generation: '4x' })
    for (const key of ['upscaler', 'frame_generator']) {
      assert.equal(app.settingValue(key), 'xess')
      assert.equal(app.settingValue(key, 'saved'), saved ?? 'default')
    }
    assert.ok(!app.frameGenerationOptions().find(opt => opt.value === '4x').disabled)
    app.saveTitleSetting('frame_generator', 'default')
    assert.deepEqual(app.batch, { frame_generator: 'default' }, 'Auto keeps the multiplier')
  }
  assert.equal(launcher(intel, { upscaler: 'off' }).settingValue('upscaler'), 'off', 'TAAU can still be chosen')
  assert.equal(launcher(amd, {}).settingValue('upscaler'), 'default')
})

test('on NVIDIA FSR, which the engine lacks, is DLSS, and the saved choice stays as it is', () => {
  const app = launcher(nvidia, { upscaler: 'fsr', frame_generator: 'fsr' })
  for (const key of ['upscaler', 'frame_generator']) {
    assert.equal(app.settingValue(key), 'dlss')
    assert.equal(app.settingValue(key, 'saved'), 'fsr')
  }
})

test('Auto and FSR on AMD, and XeSS off Intel clamp high multipliers', () => {
  for (const [gpu, generator] of [[amd, 'default'], [amd, 'fsr'], [nvidia, 'xess']]) {
    const app = launcher(gpu, { frame_generator: 'dlss', frame_generation: '3x' })
    app.saveTitleSetting('frame_generator', generator)
    assert.deepEqual(app.batch, { frame_generator: generator, frame_generation: '2x' })
    assert.equal(app.settingValue('frame_generation'), '2x')
  }
})

test('Auto preserves the multiplier on NVIDIA and unknown GPUs, and valid choices stay untouched', () => {
  for (const [gpu, generator, amount] of [
    [nvidia, 'default', '4x'], [undefined, 'default', '4x'], [{ gpu: 'Unknown' }, 'default', '4x'],
    [intel, 'xess', '4x'], [amd, 'default', '2x'], [amd, 'default', 'off'],
  ]) {
    const app = launcher(gpu, { frame_generator: 'dlss', frame_generation: amount })
    app.saveTitleSetting('frame_generator', generator)
    assert.equal(app.settingValue('frame_generation'), amount)
    assert.deepEqual(app.batch, { frame_generator: generator })
  }
})

test('Raw reflections can be changed only on NVIDIA with DLSS and Ray Reconstruction on', () => {
  const dim = (gpu, values) =>
    Object.assign(launcher(gpu, values), {
      config: { launch: {} }, t: (text, ...args) => text.replace(/\{(\d)\}/g, (_, i) => args[i]),
    }).getFieldDimState('raw_reflections')
  for (const upscaler of ['default', 'dlss', 'fsr']) {
    assert.ok(!dim(nvidia, { upscaler, ray_reconstruction: 'on' })?.disabled, upscaler)
  }
  for (const upscaler of ['xess', 'off']) {
    assert.equal(dim(nvidia, { upscaler, ray_reconstruction: 'on' }).offHint, 'Only when Upscaler is set to DLSS or Auto.')
  }
  for (const rr of ['default', 'off']) {
    const off = dim(nvidia, { upscaler: 'dlss', ray_reconstruction: rr, raw_reflections: 'on' })
    assert.equal(off.disabled, true)
    assert.match(off.offHint, /Turn on .*Ray Reconstruction.* first/)
  }
  for (const gpu of [amd, intel]) {
    assert.equal(dim(gpu, { upscaler: 'dlss', ray_reconstruction: 'on' }).disabled, true)
  }
})

test('manual multipliers and INT8 changes save only the effective unlocker and refresh its warning', () => {
  for (const arch of ['ada', 'blackwell', 'ampere', 'turing']) {
    const app = launcher({ ...nvidia, arch }, { neural_rendering: 'on' })
    const launch = { useMfgUnlocker: true, dlssInt8: 'off' }
    const writes = []
    Object.assign(app, {
      hardwarePending: false, config: { launch }, tx: String, launchFields: [],
      saveConfig: async () => { writes.push({ ...launch }) }, refreshSettingsViewPreservingFocus() {},
    })
    const older = ['ampere', 'turing'].includes(arch)
    for (const value of ['2x', '3x', '4x', '2x']) {
      app.saveSegmentedSetting('frame_generation', value)
      const unlock = older || (arch === 'ada' && value !== '2x')
      assert.equal(launch.useMfgUnlocker, unlock)
      assert.equal(app.getFieldDimState('useMfgUnlocker').disabled, !unlock)
      assert.equal(app.neuralRenderingWarning().includes('openNR'), unlock)
    }
    app.values.upscaler = 'xess'
    assert.equal(app.getFieldDimState('dlssInt8').disabled, !older)
    assert.equal(app.getFieldDimState('ray_reconstruction').disabled, true)
    app.setLaunchOptionValue('dlssInt8', 'm-int8')
    assert.equal(writes.at(-1).useMfgUnlocker, false)
    assert.equal(app.getFieldDimState('useMfgUnlocker').disabled, true)
    assert.equal(app.neuralRenderingWarning(), '')
    app.setLaunchOptionValue('dlssInt8', 'off')
    assert.equal(writes.at(-1).useMfgUnlocker, older)
    app.saveSegmentedSetting('frame_generator', 'xess')
    assert.equal(app.getFieldDimState('dlssInt8').disabled, true)
    assert.equal(launch.useMfgUnlocker, older, 'XeSS keeps the choice for the next switch to DLSS')
    // With openNR on, the unlocker loads only for a saved DLSS choice.
    assert.equal(app.getFieldDimState('useMfgUnlocker').disabled, true)
    app.values.neural_rendering = 'off'
    assert.equal(app.getFieldDimState('useMfgUnlocker').disabled, true)
    app.values.neural_rendering = 'on'
    assert.equal(app.neuralRenderingWarning(), '')
    app.saveSegmentedSetting('frame_generator', 'dlss')
    assert.equal(launch.useMfgUnlocker, older)
    app.saveSegmentedSetting('frame_generation', 'default')
    assert.equal(launch.useMfgUnlocker, older, 'keep the preference for the next DLSS launch')
    assert.equal(app.getFieldDimState('useMfgUnlocker').disabled, true)
    app.values.neural_rendering = 'off'
    assert.equal(app.getFieldDimState('useMfgUnlocker').disabled, true)
    app.values.neural_rendering = 'on'
    assert.equal(app.neuralRenderingWarning(), '')
    launch.useMfgUnlocker = false
    app.saveSegmentedSetting('frame_generation', 'off')
    assert.equal(launch.useMfgUnlocker, false, 'turning frame generation off never opts back in')
  }
})

test('the save confirmation names the selected default option', () => {
  for (const [key, label] of [['frame_generation', 'Frame generation'], ['display_mode', 'Display mode'], ['texture_detail', 'Texture quality']]) {
    const app = launcher(nvidia, {})
    const clicked = segmentedTitleControls[key].find(opt => opt.value === 'default')
    assert.notEqual(clicked.label, 'Auto')
    app.saveTitleSetting(key, clicked.value)
    assert.deepEqual(app.flashes, [label + ': ' + clicked.label])
  }
})

test('switching HDR off confirms Off, the label of the switch position', () => {
  const app = launcher(nvidia, { hdr: 'on' })
  app.saveTitleSetting('hdr', titleSwitchOff.hdr)
  assert.deepEqual(app.flashes, ['HDR: Off'])
})

test('HDR controls remain gated and use the runtime choices in the split renderer', () => {
  const app = launcher(nvidia, { hdr: 'default' })
  Object.assign(app, {
    config: { launch: {} }, fovSlider, percentageKeys,
    t: (text, ...args) => text.replace(/\{(\d+)\}/g, (_, index) => String(args[Number(index)])),
  })
  for (const [key, choices, expected] of [
    ['hdr_peak_brightness', ['400', '1000', '4000'], '1000 nits'],
    ['hdr_black_level', ['0', '5', '10'], '5'],
    ['hdr_brightness', ['0', '50', '100'], '50'],
    ['hdr_paper_white', ['80', '200', '400'], '200 nits'],
  ]) {
    app.definitions.set(key, { choices, defaultDetail: choices[1] })
    for (const hdr of ['default', 'off', 'on']) {
      app.values.hdr = hdr
      assert.equal(app.getFieldDimState(key).disabled, hdr !== 'on', `${key}: ${hdr}`)
    }
    assert.equal(app.formatSliderReadout(key, choices[1]).text, expected)
    const reset = app.formatSliderReadout(key, 'default')
    assert.equal(reset.index, 0)
    assert.equal(reset.text, `Auto (${expected})`)
    assert.equal(app.formatSliderReadout(key, choices[0]).index, 1)
  }
})

test('save feedback follows non-default option labels and retains ordinary Auto labels', () => {
  for (const [key, value, label] of [
    ['texture_detail', '1 level down', 'Half'], ['texture_detail', '2 levels down', 'Quarter'],
    ['panel_key', 'f12', 'F12'], ['panel_key', 'pageup', 'Page Up'], ['panel_key', 'off', 'Off'],
    ['perf_alerts', 'always', 'Always'], ['upscaler', 'off', 'Game Default (TAAU)'], ['taa', '0', 'Off'], ['taa', '1', 'On'], ['taa', '2', 'On (alternate)'], ['motion_blur', 'default', 'Auto'],
  ]) {
    const app = launcher(nvidia, {})
    app.saveTitleSetting(key, value)
    assert.deepEqual(app.flashes, [settingCopy[key].label + ': ' + label])
    assert.equal(app.batch[key], value)
  }
})

test('the save flash uses the short label and keeps the full detail in the tooltip', () => {
  const pill = { classList: { add() {}, remove() {}, toggle() {} } }
  const state = {
    el: () => pill, tab: 'Settings', savingCount: 0, tx: String, t: String,
    saveFlashText: 'Saved · Frame generation: 3×',
  }
  const update = statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === 'updateSyncPill')
  new Script(launcherScript(update.getText())).runInNewContext(state)
  state.updateSyncPill()
  assert.match(pill.innerHTML, /<span>Saved<\/span>/)
  assert.doesNotMatch(pill.innerHTML, /Frame generation/)
  assert.equal(pill.title, state.saveFlashText)
  state.saveFlashText = ''
  state.updateSyncPill()
  assert.equal(pill.title, 'Changes save automatically')
})

test('Neural Rendering is opt-in on eligible native RTX GPUs with an upscaler and stale preferences can be disabled', () => {
  const rtx = { ...nvidia, gpu: 'NVIDIA GeForce RTX 5070 Ti', arch: 'blackwell' }
  const dim = (gpu, saved = {}, runnerChoices = []) => {
    const app = launcher(gpu, saved)
    app.config = { launch: {} }
    app.boot = { platform: { runnerChoices } }
    app.friendlyDescriptions = { neural_rendering: 'Experimental DLSS 5' }
    return key => app.getFieldDimState(key).disabled
  }
  // (NVIDIA's core offers the model on RTX 50 only, and the engine has no way around it.)
  for (const gpu of [amd, intel, undefined, nvidia, ...['turing', 'ampere', 'ada', 'unknown'].map(arch => ({ ...nvidia, arch }))]) {
    assert.equal(dim(gpu)('neural_rendering'), true)
    assert.equal(dim(gpu, { neural_rendering: 'on' })('neural_rendering'), false)
    assert.equal(dim(gpu, { neural_rendering: 'on' })('neural_rendering_scale'), true)
  }
  const wine = ['proton', 'wine']
  assert.equal(dim(rtx, {}, wine)('neural_rendering'), true)
  const stale = dim(rtx, { neural_rendering: 'on' }, wine)
  assert.equal(stale('neural_rendering'), false)
  assert.equal(stale('neural_rendering_scale'), true)
  for (const upscaler of ['default', 'dlss', 'fsr']) { // (FSR counts as DLSS here.)
    const off = dim(rtx, { upscaler })
    assert.equal(off('neural_rendering'), false)
    assert.equal(off('neural_rendering_scale'), true)
    assert.equal(dim(rtx, { upscaler, neural_rendering: 'on' })('neural_rendering_scale'), false)
  }
  for (const upscaler of ['off', 'unknown', 'xess']) {
    assert.equal(dim(rtx, { upscaler })('neural_rendering'), true)
    assert.equal(dim(rtx, { upscaler, neural_rendering: 'on' })('neural_rendering'), false)
    assert.equal(dim(rtx, { upscaler, neural_rendering: 'on' })('neural_rendering_scale'), true)
  }
  assert.equal(titleSwitchOff.neural_rendering, 'off')
  assert.deepEqual(segmentedTitleControls.neural_rendering_scale.map(o => o.value), ['default', '75%', '50%', '25%'])
  const app = launcher(rtx, { neural_rendering: 'on' })
  app.saveTitleSetting('neural_rendering_scale', '25%')
  assert.deepEqual(app.batch, { neural_rendering_scale: '25%' })
  assert.equal(app.settingValue('neural_rendering'), 'on')
})

test('Frame Warp works with DLSS or Auto Frame Generation on NVIDIA, with DLSS as the upscaler', () => {
  for (const upscaler of ['default', 'dlss']) {
    for (const frame_generator of ['dlss', 'default']) {
      for (const frame_generation of ['2x', '3x', '4x']) {
        const app = launcher(nvidia, { upscaler, frame_generator, frame_generation, frame_warp: 'off' })
        app.config = { launch: {} }
        const dim = app.getFieldDimState('frame_warp')
        assert.equal(dim.disabled, false, [upscaler, frame_generator, frame_generation].join(' '))
        assert.equal(dim.offHint, undefined)
        assert.equal(app.getFieldDimState('frame_warp_reach').disabled, true)
        app.saveTitleSetting('frame_warp', 'on')
        assert.deepEqual(app.batch, { frame_warp: 'on' })
        assert.equal(app.getFieldDimState('frame_warp_reach').disabled, false)
      }
    }
  }
})

test('XeSS blocks Frame Warp only while generating frames and allow clearing a saved conflict', () => {
  for (const frame_generator of ['xess']) {
    const saved = launcher(nvidia, { upscaler: 'dlss', frame_generator, frame_generation: '2x', frame_warp: 'on' })
    saved.config = { launch: {} }
    assert.equal(saved.getFieldDimState('frame_warp').disabled, false, frame_generator)
    assert.equal(saved.getFieldDimState('frame_warp_reach').disabled, true, frame_generator)
    saved.saveTitleSetting('frame_warp', titleSwitchOff.frame_warp)
    assert.deepEqual(saved.batch, { frame_warp: 'off' })
    const blocked = saved.getFieldDimState('frame_warp')
    assert.equal(blocked.disabled, true, frame_generator)
    assert.equal(blocked.offHint, 'Frame Warp with Frame Generation requires DLSS Frame Generation.')

    for (const off of ['off', 'default']) {
      saved.saveTitleSetting('frame_generation', off)
      assert.equal(saved.getFieldDimState('frame_warp').disabled, false, frame_generator)
    }
  }
})

test('a saved Frame Warp preference says it is paused without DLSS and stays switchable', () => {
  const pausedHint = 'Only when Upscaler is set to DLSS or Auto.'
  const upscalerHint = pausedHint
  const generatorHint = 'Frame Warp with Frame Generation requires DLSS Frame Generation.'
  const app = launcher(nvidia, { upscaler: 'dlss', frame_generator: 'xess', frame_generation: '2x', frame_warp: 'on' })
  app.config = { launch: {} }
  // The handlers run in another realm, so compare plain copies.
  const dim = (target, key) => ({ ...target.getFieldDimState(key) })
  const warp = () => dim(app, 'frame_warp')
  const reach = () => dim(app, 'frame_warp_reach')
  // The Frame Generation row already warns about the generator, so the switch does not repeat it.
  assert.deepEqual(warp(), { disabled: false })
  assert.deepEqual(reach(), { disabled: true, offHint: generatorHint })
  // Both requirements fail: the switch says it is paused and reach names the upscaler first.
  app.saveTitleSetting('upscaler', 'off')
  assert.deepEqual(warp(), { disabled: false, offHint: pausedHint })
  assert.deepEqual(reach(), { disabled: true, offHint: upscalerHint })
  app.saveTitleSetting('frame_generation', 'off')
  assert.deepEqual(warp(), { disabled: false, offHint: pausedHint })
  assert.deepEqual(reach(), { disabled: true, offHint: upscalerHint })
  for (const upscaler of ['default', 'dlss']) {
    app.saveTitleSetting('upscaler', upscaler)
    assert.deepEqual(warp(), { disabled: false }, upscaler)
    assert.deepEqual(reach(), { disabled: false }, upscaler)
  }
  assert.equal(app.settingValue('frame_warp'), 'on')
  // Once switched off, the existing requirement hints return.
  app.saveTitleSetting('upscaler', 'off')
  app.saveTitleSetting('frame_warp', 'off')
  assert.deepEqual(warp(), { disabled: true, offHint: upscalerHint })
  app.saveTitleSetting('upscaler', 'dlss')
  assert.deepEqual(warp(), { disabled: false })
  assert.deepEqual(reach(), { disabled: true, offHint: 'Turn on {0} first.' })
  // Other GPUs keep their existing behavior: the saved switch stays clearable without a pause note.
  const other = launcher(amd, { upscaler: 'off', frame_warp: 'on' })
  other.config = { launch: {} }
  assert.deepEqual(dim(other, 'frame_warp'), { disabled: false })
})

test('Frame Warp reports GPU and upscaler requirements before generator conflicts', () => {
  for (const [gpu, upscaler, hint] of [
    [amd, 'fsr', friendlyDescriptions.frame_warp],
    [intel, 'off', friendlyDescriptions.frame_warp],
    [nvidia, 'xess', 'Only when Upscaler is set to DLSS or Auto.'],
  ]) {
    const app = launcher(gpu, { upscaler, frame_generator: 'fsr', frame_generation: '2x' })
    app.config = { launch: {} }
    const dim = app.getFieldDimState('frame_warp')
    assert.equal(dim.disabled, true)
    assert.equal(dim.offHint, hint)
  }
})

test('Frame Warp is an NVIDIA switch that can always be turned off', () => {
  assert.equal(titleSwitchOff.frame_warp, 'off')
  for (const gpu of [nvidia, amd, intel, undefined]) {
    for (const upscaler of ['default', 'dlss', 'fsr', 'xess', 'off']) {
      const app = launcher(gpu, { upscaler })
      app.config = { launch: {} }
      // (A saved FSR counts as DLSS on NVIDIA: the engine has none.)
      const unavailable = gpu !== nvidia || !['default', 'dlss', 'fsr'].includes(upscaler)
      assert.equal(app.getFieldDimState('frame_warp').disabled, unavailable)
      assert.equal(app.getFieldDimState('frame_warp_reach').disabled, true)
      app.saveTitleSetting('frame_warp', 'on')
      assert.deepEqual(app.batch, { frame_warp: 'on' })
      assert.equal(app.getFieldDimState('frame_warp').disabled, false)
      assert.equal(app.getFieldDimState('frame_warp_reach').disabled, unavailable)
      app.saveTitleSetting('frame_warp', titleSwitchOff.frame_warp)
      assert.deepEqual(app.batch, { frame_warp: 'off' })
      assert.equal(app.getFieldDimState('frame_warp_reach').disabled, true)
    }
  }
})

test('the launcher and the engine offer the same frame rate limits, every whole number from 20 to 240', async () => {
  const { readFileSync } = await import('node:fs')
  const every = Array.from({ length: 221 }, (_, i) => String(i + 20))
  for (const table of ['../../crates/larp-game/src/settings.rs', '../../engine/crates/larp-game/src/settings.rs']) {
    const rust = readFileSync(new URL(table, import.meta.url), 'utf8')
    const block = rust.slice(rust.indexOf('key: "frame_rate"'))
    assert.deepEqual(block.slice(block.indexOf('numbers!['), block.indexOf('when:')).match(/\d+/g), every)
  }
  for (const [position, value] of ['default', ...every].entries()) {
    const slider = fovSlider(every, value, 'Auto (30)', String)
    assert.deepEqual([slider.index, slider.text], [position, position ? value : 'Auto (30)'])
  }
})

const writeHandlers = ['applySetupFix', 'applyPresetSettings', 'flushSettingWrites', 'reportSaveFailure',
  'saveConfig', 'listenForClose', 'closeAfterSaving', 'flushPendingWrites', 'runAction']
const writesScript = new Script(launcherScript(statements
  .filter(node => ts.isFunctionDeclaration(node) && writeHandlers.includes(node.name?.text))
  .map(node => node.getText().replace(/^export /, '')).join('\n')))

function writeFixture() {
  const calls = [], notices = []
  const appWindow = {
    async onCloseRequested(handler) { appWindow.request = handler; return () => calls.push('unlisten') },
    async close() { calls.push('close') },
  }
  const app = {
    config: { activeProfile: 'Mine', paths: { dataDir: 'data' }, launch: { console: 'series-x' } },
    values: { bvh_quality: 'ultra' }, pendingSettingWrites: {}, settingsRequest: 0, savingCount: 0,
    setupResults: {}, tab: 'System', structuredClone, t: String, el() {}, updateSyncPill() {},
    configQueue: Promise.resolve(), settingsQueue: Promise.resolve(), bindingsQueue: Promise.resolve(),
    renderPane() {}, refreshSettings() {}, flashSaved() {}, window: { clearTimeout() {} },
    setTimeout, clearTimeout, CLOSE_FLUSH_TIMEOUT_MS: 5000,
    recommendedPreset: () => ({ console: 'series-s', texture: 'default' }),
    consoleProfileEdit: console => ({ launch: { console }, settings: { bvh_quality: 'default' } }),
    setNotice(error) { notices.push(String(error)) }, notices, calls, appWindow,
    closing: false, closeFlushFailed: false, closeListener: undefined, updateLocksClose: () => false,
    isTauri: () => true, getCurrentWindow: () => appWindow,
    async invoke(cmd, args) {
      if (cmd === 'save_config') calls.push(args.config.launch.console)
      else if (cmd === 'save_settings') {
        calls.push({ ...args.changes })
        return app.saveIni()
      } else if (cmd === 'finish_close') {
        calls.push('finish_close')
        return app.finishClose ? app.finishClose() : true
      } else assert.fail(cmd)
    },
  }
  writesScript.runInNewContext(app)
  return app
}

test('PC Setup rolls back the saved console and reports a rejected INI write', async () => {
  const app = writeFixture()
  app.saveIni = () => { throw Error('settings.ini read only') }
  assert.equal(await app.applySetupFix('preset'), false)
  assert.deepEqual(app.calls, ['series-s', { bvh_quality: 'default' }, 'series-x'])
  assert.equal(app.config.launch.console, 'series-x')
  assert.match(app.setupResults.preset, /read only/)
  assert.match(app.notices[0], /read only/)
})

test('custom and native close drain debounce timers and call finish_close without unlistening', async () => {
  for (const native of [false, true]) {
    const app = writeFixture()
    const ini = Promise.withResolvers()
    app.saveIni = () => ini.promise
    app.settingFlushTimer = 1
    app.colorSaveTimer = 2
    app.pendingSettingWrites.gamma = '15'
    app.listenForClose()
    const close = native
      ? app.appWindow.request({ preventDefault() { app.calls.push('prevented') } })
      : app.runAction('win-close')
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(app.settingFlushTimer, undefined)
    assert.equal(app.colorSaveTimer, undefined)
    assert.deepEqual(app.calls, [...(native ? ['prevented'] : []), 'series-x', { gamma: '15' }])
    app.pendingSettingWrites.gamma = '16'
    app.settingFlushTimer = 3
    ini.resolve({ gamma: '15' })
    await close
    // Listener stays registered and window closes via finish_close (safe across F5 reload and busy refusals).
    assert.deepEqual(app.calls.slice(-2), [{ gamma: '16' }, 'finish_close'])
    assert.ok(!app.calls.includes('unlisten'))
    assert.ok(!app.calls.includes('close'))
    assert.ok(app.closeListener)
  }
})

test('a failed close flush keeps the window open, skips finish_close, and lets a second close exit', async () => {
  const app = writeFixture()
  app.saveIni = () => { throw Error('write failed') }
  app.pendingSettingWrites.gamma = '15'
  app.listenForClose()
  await app.appWindow.request({ preventDefault() { app.calls.push('prevented') } })
  assert.deepEqual(app.calls, ['prevented', { gamma: '15' }])
  assert.match(app.notices.at(-1), /write failed/)
  assert.ok(!app.calls.includes('finish_close'))
  // Second close after failure exits without getting stuck forever.
  await app.runAction('win-close')
  assert.equal(app.calls.at(-1), 'finish_close')
})

test('Neural Rendering live tuning controls expose passes, style, strength, detail and preset options', () => {
  const rtx = { ...nvidia, gpu: 'NVIDIA GeForce RTX 5070 Ti', arch: 'blackwell' }
  const dim = (gpu, saved = {}) => {
    const app = launcher(gpu, saved)
    app.config = { launch: {} }
    app.boot = { platform: { runnerChoices: [] } }
    app.friendlyDescriptions = { neural_rendering: 'Experimental DLSS 5' }
    return key => app.getFieldDimState(key).disabled
  }
  assert.deepEqual(segmentedTitleControls.neural_rendering_passes.map(o => o.value), ['default', '2x', '3x'])
  assert.deepEqual(segmentedTitleControls.neural_rendering_style.map(o => o.value), ['default', 'standard', 'cinematic'])
  assert.deepEqual(segmentedTitleControls.neural_rendering_strength.map(o => o.value), ['default', '80%', '60%', '40%', '20%'])
  assert.deepEqual(segmentedTitleControls.neural_rendering_detail.map(o => o.value), ['default', '75%', '50%', '25%', '0%'])
  assert.deepEqual(segmentedTitleControls.neural_rendering_local_tone.map(o => o.value), ['default', '25%', '50%', '75%', '100%'])
  assert.deepEqual(segmentedTitleControls.neural_rendering_skin_detail.map(o => o.value), ['default', '0%', '25%', '50%', '75%', '100%'])
  assert.deepEqual(segmentedTitleControls.neural_rendering_auto_mask.map(o => o.value), ['default', 'off'])
  assert.deepEqual(segmentedTitleControls.neural_rendering_preset.map(o => o.value), ['default', 'A', 'B'])
  for (const child of [
    'neural_rendering_passes',
    'neural_rendering_style',
    'neural_rendering_strength',
    'neural_rendering_detail',
    'neural_rendering_local_tone',
    'neural_rendering_skin_detail',
    'neural_rendering_auto_mask',
    'neural_rendering_preset',
  ]) {
    assert.equal(dim(amd, { upscaler: 'fsr', neural_rendering: 'on' })(child), true, child)
    assert.equal(dim(rtx, { upscaler: 'dlss' })(child), true, child)
    assert.equal(dim(rtx, { upscaler: 'dlss', neural_rendering: 'on' })(child), false, child)
    assert.equal(dim(rtx, { upscaler: 'off', neural_rendering: 'on' })(child), true, child)
  }
})

test('Allow tearing shows the VSync precedence instead of rewriting either choice (#4933)', () => {
  const app = launcher(nvidia, {})
  const launch = { vsync: false, allowTearing: true }
  Object.assign(app, {
    hardwarePending: false, config: { launch }, tx: String, launchFields: [],
    saveConfig: async () => {}, refreshSettingsViewPreservingFocus() {},
  })
  assert.equal(app.getFieldDimState('allowTearing').disabled, false)
  // The runtime paces with VSync whenever LARP_VSYNC is set, so the tearing
  // row is dimmed with an explanation while VSync is on. The saved value is
  // never rewritten: settings and profiles saved with both on keep it,
  // and trying VSync once no longer clears the tearing choice (#4933).
  app.setLaunchOptionValue('vsync', true)
  assert.equal(launch.allowTearing, true, 'turning VSync on keeps the saved tearing choice')
  const dim = app.getFieldDimState('allowTearing')
  assert.equal(dim.disabled, true)
  assert.match(dim.offHint, /VSync/)
  app.setLaunchOptionValue('vsync', false)
  assert.equal(launch.allowTearing, true)
  assert.equal(app.getFieldDimState('allowTearing').disabled, false, 'the row returns with its value after VSync is off')
  // A config loaded with both on never goes through the click handler and
  // still shows the dimmed row.
  Object.assign(launch, { vsync: true, allowTearing: true })
  assert.equal(app.getFieldDimState('allowTearing').disabled, true)
  // Tearing already off stays off through a VSync round-trip.
  Object.assign(launch, { vsync: false, allowTearing: false })
  app.setLaunchOptionValue('vsync', true)
  app.setLaunchOptionValue('vsync', false)
  assert.equal(launch.allowTearing, false)
})
