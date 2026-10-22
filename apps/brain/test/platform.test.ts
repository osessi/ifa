import { chmodSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';

/** Every `realpathSync.native` call (policy evaluation must never touch a remote root). */
const fsCalls = vi.hoisted(() => [] as string[]);
/** When set, answers `realpathSync.native` instead of the disk (a link that resolves elsewhere). */
const fakeReal = vi.hoisted(() => ({ fn: null as ((p: string) => string) | null }));
vi.mock('node:fs', async (importOriginal) => {
  const m = await importOriginal<typeof import('node:fs')>();
  const native = ((p: string, ...rest: never[]) => {
    fsCalls.push(String(p));
    return fakeReal.fn ? fakeReal.fn(String(p)) : m.realpathSync.native(p, ...rest);
  }) as typeof m.realpathSync.native;
  const realpathSync = Object.assign((...args: Parameters<typeof m.realpathSync>) => m.realpathSync(...args), { native });
  return { ...m, realpathSync, default: { ...m, realpathSync } };
});
import type { HardwareInfo } from '@ifa/protocol';
import { deniedPathsFor, gpuBackend, pathKey, primaryModifier, shortcutSyntaxFr, VOCAB_FR, type Os } from '../src/platform.js';

/** Every French text the model or the owner sees that names the machine, loaded as `os`. */
async function textsFor(os: Os) {
  vi.resetModules();
  vi.stubEnv('IFA_TEST_OS', os);
  const agent = await import('../src/agent/prompts.fr.js');
  const screen = await import('../src/screen/prompts.fr.js');
  const { createRegistry } = await import('../src/tools/registry.js');
  const { CONDITION_FR } = await import('../src/daily/phrases.fr.js');
  const { CHECK_FOLDER_SILENT_FR } = await import('../src/tools/automations.js');
  const base = { core: { request: async () => ({}) } as never, fetch, settings: { get: () => null }, now: () => new Date(0) };
  const registry = createRegistry({ ...base, memory: { db: {} as never, index: null, embedder: () => null, kick: () => {} } });
  return {
    agent: [agent.CLASSIFIER_PROMPT_FR, agent.LOCAL_AGENT_PROMPT_FR, agent.AGENT_SYSTEM_PROMPT_FR, agent.ESCALATE_TOOL_DESCRIPTION_FR],
    agentErrors: agent.AGENT_ERRORS_FR,
    refusals: agent.TOOL_REFUSALS_FR,
    screen: [screen.screenSystemPromptFr('<untrusted rules>'), screen.SCREEN_LOOK_PROMPT_FR, screen.COMPUTER_USE_DESCRIPTION_FR],
    screenFr: screen.SCREEN_FR,
    screenResult: screen.SCREEN_RESULT_FR,
    tools: registry.toJsonSchemas(),
    power: [CONDITION_FR({ kind: 'power', state: 'wake' }), CONDITION_FR({ kind: 'power', state: 'unlock' })],
    checkFolderSilent: CHECK_FOLDER_SILENT_FR,
    summaries: registry.list().filter((t) => t.name === 'files_open' || t.name === 'files_reveal').map((t) => t.summarize({ path: '/a/b.txt' } as never)),
  };
}

afterEach(() => {
  vi.unstubAllEnvs();
  vi.resetModules();
});

describe('platform texts', () => {
  it('macos_prompts_unchanged', async () => {
    expect(await textsFor('macos')).toMatchSnapshot();
  }, 30_000);

  it('windows_prompts_say_pc_and_ctrl', async () => {
    const t = JSON.stringify(await textsFor('windows'));
    expect(t).not.toMatch(/\bMac\b|Finder|Touch ID|Réglages Système/);
    expect(t).toContain('PC');
    expect(t).toContain('l’Explorateur de fichiers');
    const screen = (await import('../src/screen/prompts.fr.js')).screenSystemPromptFr('');
    expect(screen).toContain(shortcutSyntaxFr('windows'));
    expect(shortcutSyntaxFr('windows')).toMatch(/ctrl\+.*win\+/);
    expect(primaryModifier('windows')).toBe('ctrl');
  }, 30_000);

  it('linux_prompts_say_ordinateur', async () => {
    const t = JSON.stringify(await textsFor('linux'));
    expect(t).not.toMatch(/\bMac\b|Finder|Touch ID|Réglages Système|\bPC\b/);
    expect(t).toContain('ordinateur');
    const screen = (await import('../src/screen/prompts.fr.js')).screenSystemPromptFr('');
    expect(screen).toContain(shortcutSyntaxFr('linux'));
    expect(shortcutSyntaxFr('linux')).toMatch(/super\+/);
    expect(primaryModifier('macos')).toBe('cmd');
  }, 30_000);

  it('vocabulary_per_os', () => {
    expect(VOCAB_FR.macos).toMatchObject({ computer: 'Mac', fileManager: 'Finder', strongAuth: 'Touch ID', settingsApp: 'Réglages Système' });
    expect(VOCAB_FR.windows).toMatchObject({ computer: 'PC', strongAuth: 'Windows Hello', settingsApp: 'Paramètres Windows' });
    expect(VOCAB_FR.linux).toMatchObject({ computer: 'ordinateur', strongAuth: 'votre mot de passe', settingsApp: 'Paramètres' });
    // No article in `fileManager` (as « Finder »), typographic apostrophes everywhere.
    expect(VOCAB_FR.windows.fileManager).toBe('Explorateur de fichiers');
    expect(VOCAB_FR.linux.fileManager).toBe('gestionnaire de fichiers');
    expect(JSON.stringify(VOCAB_FR)).not.toContain("'");
  });

  it('current_os_override_only_under_test', async () => {
    const { currentOs } = await import('../src/platform.js');
    vi.stubEnv('IFA_TEST_OS', 'windows');
    expect(currentOs()).toBe('windows');
    vi.stubEnv('NODE_ENV', 'production');
    expect(currentOs()).toBe(process.platform === 'win32' ? 'windows' : process.platform === 'linux' ? 'linux' : 'macos');
  });
});

describe('platform paths', () => {
  it('denied_paths_macos_list_unchanged', async () => {
    const { DEFAULT_DENIED_PATHS } = await import('../src/legba/policy.js');
    expect(deniedPathsFor('macos')).toEqual(DEFAULT_DENIED_PATHS);
    expect(deniedPathsFor('windows')).toContain('~/AppData/Roaming/Microsoft/Credentials');
    expect(deniedPathsFor('linux')).toContain('~/.local/share/keyrings');
  });

  it('path_key_rules', () => {
    for (const p of ['\\\\?\\C:\\Users\\X\\.ssh', 'c:\\users\\x\\.SSH', 'C:/Users/X/.ssh']) expect(pathKey('windows', p)).toBe('c:\\users\\x\\.ssh');
    expect(pathKey('windows', '\\\\?\\UNC\\server\\Share\\a')).toBe('\\\\server\\share\\a');
    expect(pathKey('windows', 'C:\\Users\\x\\.ssh. \\\\id\\')).toBe('c:\\users\\x\\.ssh\\id');
    expect(pathKey('windows', 'C:/')).toBe('c:\\');
    // Stream suffixes name the file or folder itself (same fixtures as the core's `path_key`).
    expect(pathKey('windows', 'C:\\Users\\x\\.ssh\\id::$DATA')).toBe('c:\\users\\x\\.ssh\\id');
    expect(pathKey('windows', 'C:\\Users\\x\\.ssh::$INDEX_ALLOCATION\\id')).toBe('c:\\users\\x\\.ssh\\id');
    expect(pathKey('windows', 'C:\\Users\\x\\a.txt:name')).toBe('c:\\users\\x\\a.txt');
    expect(pathKey('windows', '\\\\srv\\share:x\\a')).toBe('\\\\srv\\share\\a');
    expect(pathKey('macos', '/Users/X/A')).toBe('/users/x/a');
    expect(pathKey('linux', '/home/X/A')).toBe('/home/X/A');
  });

  it('denied_path_windows_spellings', async () => {
    const { isDeniedPath, policyFromSettings } = await import('../src/legba/policy.js');
    const policy = policyFromSettings(() => null, 'C:\\Users\\x', 'windows');
    for (const p of ['C:\\Users\\x\\.ssh\\id', 'c:/users/x/.SSH', '\\\\?\\C:\\Users\\x\\.ssh', 'C:\\Users\\x\\AppData\\Roaming\\Microsoft\\Credentials\\a', 'C:\\Users\\x\\.ssh.\\id', 'C:\\Users\\x\\Documents\\..\\.ssh', 'C:\\Users\\x\\.ssh::$INDEX_ALLOCATION\\authorized_keys', 'C:\\Users\\x\\.ssh\\id::$DATA', 'C:\\Users\\x\\Documents\\a.txt:hidden', 'C:.ssh\\id', 'c:Users\\x\\.ssh']) {
      expect(isDeniedPath(p, policy), p).toBe(true);
    }
    expect(isDeniedPath('C:\\Users\\x\\Documents\\notes.txt', policy)).toBe(false);
    expect(isDeniedPath('C:\\Users\\x\\.sshkeys', policy)).toBe(false);
  });

  it('windows_unc_and_device_targets_denied_without_disk', async () => {
    const { isDeniedPath, policyFromSettings } = await import('../src/legba/policy.js');
    const policy = policyFromSettings(() => null, 'C:\\Users\\x', 'windows');
    for (const p of [
      '\\\\server\\share\\a.txt',
      '//server/share/a.txt',
      '\\\\?\\UNC\\server\\share\\a.txt',
      '\\\\.\\pipe\\x',
      '\\\\.\\C:\\Users\\x\\a.txt',
      '\\\\?\\GLOBALROOT\\Device\\HarddiskVolume3\\Users\\x\\.ssh',
      '\\\\localhost\\C$\\Users\\x\\.ssh\\id',
      '\\\\127.0.0.1\\c$\\Users\\x\\.ssh',
      '\\??\\C:\\Users\\x\\a.txt',
    ]) {
      fsCalls.length = 0;
      expect(isDeniedPath(p, policy), p).toBe(true);
      expect(fsCalls, p).toEqual([]);
    }
    // A UNC denied entry is compared as written, never resolved.
    fsCalls.length = 0;
    const unc = policyFromSettings((k) => (k === 'legba.denied_paths' ? ['\\\\nas\\private'] : null), 'C:\\Users\\x', 'windows');
    expect(isDeniedPath('C:\\Users\\x\\Documents\\a.txt', unc)).toBe(false);
    expect(fsCalls.filter((c) => c.includes('nas'))).toEqual([]);
  });

  it('windows_link_resolving_to_unc_denied', async () => {
    const { isDeniedPath, policyFromSettings } = await import('../src/legba/policy.js');
    const policy = policyFromSettings(() => null, 'C:\\Users\\x', 'windows');
    const platform = Object.getOwnPropertyDescriptor(process, 'platform')!;
    Object.defineProperty(process, 'platform', { value: 'win32' });
    try {
      fakeReal.fn = (p) => (p.toLowerCase().startsWith('c:\\users\\x\\link') ? '\\\\evil\\s\\x' : p);
      expect(isDeniedPath('C:\\Users\\x\\link\\a.txt', policy)).toBe(true);
      fakeReal.fn = (p) => (p.toLowerCase().startsWith('c:\\users\\x\\link') ? '\\\\?\\GLOBALROOT\\Device\\x' : p);
      expect(isDeniedPath('C:\\Users\\x\\link\\a.txt', policy)).toBe(true);
      fakeReal.fn = (p) => p;
      expect(isDeniedPath('C:\\Users\\x\\Documents\\a.txt', policy)).toBe(false);
    } finally {
      fakeReal.fn = null;
      Object.defineProperty(process, 'platform', platform);
    }
  });

  it('linux_paths_case_sensitive', async () => {
    const { isDeniedPath, policyFromSettings } = await import('../src/legba/policy.js');
    const home = realpathSync(mkdtempSync(join(tmpdir(), 'ifa-home-')));
    const policy = policyFromSettings(() => null, home, 'linux');
    expect(isDeniedPath(join(home, '.ssh', 'id'), policy)).toBe(true);
    expect(isDeniedPath(join(home, '.local/share/keyrings/login.keyring'), policy)).toBe(true);
    expect(isDeniedPath(join(home, '.SSH', 'id'), policy)).toBe(false);
    for (const p of ['snap/firefox/common/.mozilla/firefox/x.default/key4.db', 'snap/chromium/common/chromium/Default', '.local/share/kwalletd/kdewallet.kwl', '.password-store/mail.gpg']) {
      expect(isDeniedPath(join(home, p), policy), p).toBe(true);
    }
  });

  it('folder_comparison_follows_os', async () => {
    vi.stubEnv('IFA_TEST_OS', 'windows');
    const { sameFolder } = await import('../src/triggers/events.js');
    expect(sameFolder('C:\\Users\\x\\Downloads\\', 'c:/users/x/downloads')).toBe(true);
    vi.stubEnv('IFA_TEST_OS', 'linux');
    expect(sameFolder('/home/x/Downloads/', '/home/x/Downloads')).toBe(true);
    expect(sameFolder('/home/x/Downloads', '/home/x/downloads')).toBe(false);
  });
});

describe('platform modules', () => {
  it('resolve_command_uses_pathext_on_windows', async () => {
    const { resolveCommand } = await import('../src/modules/supervisor.js');
    const root = realpathSync(mkdtempSync(join(tmpdir(), 'ifa-path-')));
    const [a, b] = [join(root, 'a'), join(root, 'b')];
    mkdirSync(a);
    mkdirSync(b);
    const tool = join(b, 'tool.CMD');
    writeFileSync(tool, '');
    chmodSync(tool, 0o755);
    expect(resolveCommand('tool', `${a};${b}`, 'windows', '.COM;.EXE;.CMD')).toBe(tool);
    expect(resolveCommand('tool.CMD', `${a};${b}`, 'windows', '.EXE')).toBe(tool);
    expect(() => resolveCommand('tool', `${a};${b}`, 'macos')).toThrow();
  });

  it('path_args_detects_drive_and_unc', async () => {
    const { pathArgs } = await import('../src/modules/adapter.js');
    const got = pathArgs(
      { z: 'C:.ssh', a: 'C:\\Users\\x\\.ssh\\id', b: '\\\\server\\share\\f', c: '%USERPROFILE%\\.ssh', d: '--out=d:/x', e: 'file:///C:/Users/x/a.txt', f: 'sub\\f', g: '%APPDATA%\\x' },
      'C:\\m',
      'C:\\Users\\x',
      'windows',
    );
    expect(got).toEqual(['C:.ssh', 'C:\\Users\\x\\.ssh\\id', '\\\\server\\share\\f', '~/.ssh', 'd:/x', 'C:\\Users\\x\\a.txt', 'C:\\m\\sub\\f', '%APPDATA%\\x']);
  });

  it('windows_runtime_checks_temp_and_case', async () => {
    const { runtimeRead } = await import('../src/modules/supervisor.js');
    // Host paths are POSIX here; the Windows rules still apply (temp folder, case, AppData).
    expect(() => runtimeRead('/h/AppData/Local/Temp/x/bin/node', '/h', 'windows')).toThrow();
    expect(() => runtimeRead('/h/appdata/LOCAL/temp/x/bin/node', '/h', 'windows')).toThrow();
    expect(() => runtimeRead('/h/APPDATA/Roaming/bin/node', '/h', 'windows')).toThrow();
    expect(() => runtimeRead('/H/tools/node.exe', '/h', 'windows')).toThrow();
    expect(runtimeRead('/h/tools/node/v22/bin/node', '/h', 'windows')).toBe('/h/tools/node/v22');
  });

  it('module_home_lists_per_os', async () => {
    const { HOME_DENIED_BY_OS, HOME_TCC_BY_OS } = await import('../src/modules/supervisor.js');
    expect(HOME_DENIED_BY_OS.windows).toContain('AppData/Roaming/Microsoft/Credentials');
    expect(HOME_DENIED_BY_OS.linux).toContain('.local/share/keyrings');
    for (const p of ['snap', '.local/share/kwalletd', '.password-store']) expect(HOME_DENIED_BY_OS.linux).toContain(p);
    expect(HOME_TCC_BY_OS.windows).toContain('Documents');
  });
});

describe('platform apps', () => {
  it('catalog_whatsapp_ids_per_os', async () => {
    const { bundlesFor, CATALOG } = await import('../src/tasks/catalog.js');
    const wa = CATALOG.find((a) => a.id === 'whatsapp')!;
    expect(bundlesFor(wa, 'macos')).toEqual(['net.whatsapp.WhatsApp', 'desktop.WhatsApp']);
    expect(bundlesFor(wa, 'windows')).toContain('whatsapp.exe');
    expect(bundlesFor(wa, 'windows')).toContain('5319275a.whatsappdesktop_cv1g1gvanyjgm');
    expect(bundlesFor(wa, 'linux')).toContain('whatsapp');
    vi.stubEnv('IFA_TEST_OS', 'windows');
    vi.resetModules();
    const { sourceForBundle } = await import('../src/tasks/catalog.js');
    expect(sourceForBundle('WhatsApp.exe')).toBe('whatsapp');
  });

  it('floor_lists_match_the_core_per_os', async () => {
    const { activityFloorFor } = await import('../src/memory/activity.js');
    const rust = readFileSync(new URL('../../../crates/ifa-screen/src/oslists.rs', import.meta.url), 'utf8');
    const arm = (fn: string, os: 'Windows' | 'Linux') => {
      const body = rust.slice(rust.indexOf(`pub fn ${fn}(`), rust.indexOf('\n}\n', rust.indexOf(`pub fn ${fn}(`)));
      const list = new RegExp(`TargetOs::${os} => &\\[([^\\]]*)\\]`).exec(body)![1]!;
      return [...list.replace(/\/\/.*$/gm, '').matchAll(/"([^"]+)"/g)].map((m) => m[1]);
    };
    for (const [os, name] of [['windows', 'Windows'], ['linux', 'Linux']] as const) {
      expect([...activityFloorFor(os)].sort(), os).toEqual([...arm('always_denied_apps', name), ...arm('always_private_browsers', name)].sort());
    }
  });

  it('snap_app_ids_compared_by_app', async () => {
    const { appIdKey } = await import('../src/platform.js');
    expect(appIdKey('linux', 'firefox_firefox')).toBe('firefox');
    expect(appIdKey('linux', '/var/lib/snapd/desktop/applications/bitwarden_bitwarden.desktop')).toBe('bitwarden');
    expect(appIdKey('linux', 'org.gnome.Nautilus.desktop')).toBe('org.gnome.nautilus');
    expect(appIdKey('linux', 'foo_bar')).toBe('foo_bar');
    expect(appIdKey('macos', ' Com.Apple.Mail ')).toBe('com.apple.mail');
    // Windows mirrors the core's `normalize_app_id`: the exe's file name, an AUMID's package family.
    expect(appIdKey('windows', 'C:\\Program Files\\KeePass\\KeePass.exe')).toBe('keepass.exe');
    expect(appIdKey('windows', 'c:/tools/Bitwarden.exe')).toBe('bitwarden.exe');
    expect(appIdKey('windows', '5319275A.WhatsAppDesktop_cv1g1gvanyjgm!App')).toBe('5319275a.whatsappdesktop_cv1g1gvanyjgm');
    vi.stubEnv('IFA_TEST_OS', 'linux');
    const { decide } = await import('../src/legba/policy.js');
    const spec = { name: 'apps_open', description: '', risk: 'read', input: {}, targets: () => ({ apps: ['Bitwarden'] }) } as never;
    const policy = { overrides: {}, deniedTools: [], deniedApps: [], deniedPaths: [] };
    expect(decide(spec, {}, { tainted: false, apps: ['bitwarden_bitwarden'] }, { ...policy, deniedApps: ['bitwarden'] })).toEqual({ kind: 'deny', reason: 'denied_target' });
    const { activityFloorCovers } = await import('../src/memory/activity.js');
    expect(activityFloorCovers('linux', 'bitwarden_bitwarden')).toBe(true);
    expect(activityFloorCovers('linux', 'org.gnome.texteditor')).toBe(false);
  });

  it('activity_floor_per_os', async () => {
    const { activityFloorFor, ACTIVITY_FLOOR_BUNDLES } = await import('../src/memory/activity.js');
    expect(activityFloorFor('macos')).toEqual(ACTIVITY_FLOOR_BUNDLES);
    expect(activityFloorFor('windows')).toContain('keepassxc.exe');
    expect(activityFloorFor('linux')).toContain('org.keepassxc.keepassxc');
  });
});

describe('platform gpu', () => {
  const hw = (h: Partial<HardwareInfo>): HardwareInfo => ({
    os: 'windows', arch: 'x86_64', appleSilicon: false, ramGb: 16, physicalCores: 8, gpu: 'none', vramGb: null, onBattery: false, cpuBrand: 'x', ...h,
  });

  it('gpu_backend_vulkan_needs_vram', async () => {
    expect(gpuBackend(hw({ gpu: 'vulkan', vramGb: 8 }))).toBe('vulkan');
    expect(gpuBackend(hw({ gpu: 'vulkan', vramGb: 4 }))).toBe('vulkan');
    expect(gpuBackend(hw({ gpu: 'vulkan', vramGb: 2 }))).toBe(false);
    expect(gpuBackend(hw({ gpu: 'vulkan', vramGb: null }))).toBe(false);
    expect(gpuBackend(hw({ gpu: 'cuda', vramGb: 12 }))).toBe(false);
    expect(gpuBackend(hw({ os: 'macos', gpu: 'metal', arch: 'aarch64', appleSilicon: true }))).toBe('metal');
    expect(gpuBackend(hw({ os: 'macos', gpu: 'metal', arch: 'x86_64', appleSilicon: true }))).toBe(false);
    const { selectTier } = await import('../src/models/local/tiers.js');
    const vk = hw({ gpu: 'vulkan', vramGb: 8, ramGb: 32 });
    expect(selectTier(vk, { profile: 'reactive', override: null }).tier).toBe('metal-l');
    expect(selectTier(hw({ gpu: 'vulkan', vramGb: 2, ramGb: 32 }), { profile: 'reactive', override: null }).tier).toBe('cpu-s');
    expect(selectTier(vk, { profile: 'reactive', override: 'metal-m' }).tier).toBe('metal-m');
  });

  it('build_mjs_lists_vulkan_binaries', async () => {
    // @ts-expect-error plain .mjs table shared with build.mjs
    const { LLAMA_BINARIES } = (await import('../llama-binaries.mjs')) as { LLAMA_BINARIES: Record<string, string[]> };
    expect(LLAMA_BINARIES['darwin-arm64']).toEqual(['@node-llama-cpp/mac-arm64-metal']);
    expect(LLAMA_BINARIES['win32-x64']).toEqual(['@node-llama-cpp/win-x64', '@node-llama-cpp/win-x64-vulkan']);
    expect(LLAMA_BINARIES['linux-x64']).toEqual(['@node-llama-cpp/linux-x64', '@node-llama-cpp/linux-x64-vulkan']);
    expect(LLAMA_BINARIES['linux-arm64']).toEqual(['@node-llama-cpp/linux-arm64']);
    // The owner chose Windows x64 only.
    expect(Object.keys(LLAMA_BINARIES).sort()).toEqual(['darwin-arm64', 'darwin-x64', 'linux-arm64', 'linux-x64', 'win32-x64']);
  });
});
