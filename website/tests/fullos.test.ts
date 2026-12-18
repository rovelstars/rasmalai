import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
	DISTRO_SHA256,
	DISTRO_SIZE,
	DISTRO_URL,
	RNX_GUEST_BIN,
	RNX_MUSL_LATEST_URL,
	filesFromProject,
	installRnxCommand,
	installRnxStdlibCommand,
	mergeSnapshots,
	planSync,
	rnxStdlibArchiveUrl,
	shellQuote,
	stripLocalVendorWarning,
	versionTagFromRnxVersion
} from '../src/lib/playground/fullos/sync.ts';
import {
	bootStatusLine,
	isBootFailureState,
	isReadyState
} from '../src/lib/playground/fullos/status.ts';
import { createProject, serializeProject } from '../src/lib/playground/project-model.ts';
import { writeFile, ensureDirAll } from '../src/lib/playground/vfs.ts';
import {
	clampTermH,
	clampTreeW,
	filterFiles,
	moveActive,
	parseStoredPx
} from '../src/lib/playground/panes.ts';
import {
	allocateTab,
	cycleTab,
	exitTarget,
	hasCurrentTab,
	markExited,
	removeTab
} from '../src/lib/playground/termtabs.ts';
import {
	DEFAULT_SETTINGS,
	DEFAULT_WISP_URL,
	capRamByDevice,
	loadSettings,
	sanitizeSettings,
	seedSettingsFromEnv,
	validateWispUrl
} from '../src/lib/playground/fullos/settings.ts';

describe('fullos sync', () => {
	it('collects every project file with guest-relative paths', () => {
		const p = createProject('demo');
		ensureDirAll(p.root, '/lib');
		writeFile(p.root, '/lib/util.rnx', 'export fn v(): Int { return 1; }\n');
		writeFile(p.root, '/notes.txt', 'hello');
		const files = filesFromProject(p);
		assert.ok(files['main.rnx'].includes('fn Main'));
		assert.equal(files['lib/util.rnx'], 'export fn v(): Int { return 1; }\n');
		assert.equal(files['notes.txt'], 'hello');
		assert.equal(Object.keys(files).length, 3);
	});

	it('plans writes for new and changed files and removes for stale ones', () => {
		const prev = new Map([
			['a.rnx', 'one'],
			['b.rnx', 'two'],
			['gone.rnx', 'three']
		]);
		const plan = planSync(prev, { 'a.rnx': 'one', 'b.rnx': 'changed', 'c.rnx': 'new' });
		assert.deepEqual(plan.writes, [
			{ path: 'b.rnx', content: 'changed' },
			{ path: 'c.rnx', content: 'new' }
		]);
		assert.deepEqual(plan.removes, ['gone.rnx']);
		assert.deepEqual(planSync(prev, Object.fromEntries(prev)), { writes: [], removes: [] });
	});

	it('merges guest creations and edits without losing editor-side files', () => {
		const base = { 'main.rnx': 'v0', 'lib/util.rnx': 'u0' };
		const guestCreated = { ...base, 'guest-new.rnx': 'hi', 'nested/deep.rnx': 'deep' };
		const afterGuest = mergeSnapshots(base, base, guestCreated);
		assert.deepEqual(afterGuest.merged, guestCreated);
		assert.deepEqual(afterGuest.conflicts, []);

		// Adopt the merged state as the new base (what the boot sync does), then
		// diverge on the editor side in Instant mode and merge again: the
		// editor-created file and edit must survive the guest snapshot.
		const adopted = afterGuest.merged;
		const projectEdited = { ...adopted, 'main.rnx': 'editor', 'editor-new.rnx': 'e' };
		delete projectEdited['lib/util.rnx'];
		const guestEdited = { ...adopted, 'lib/util.rnx': 'u0' };
		const afterEditor = mergeSnapshots(adopted, projectEdited, guestEdited);
		assert.deepEqual(afterEditor.merged, {
			'main.rnx': 'editor',
			'guest-new.rnx': 'hi',
			'nested/deep.rnx': 'deep',
			'editor-new.rnx': 'e'
		});
		assert.deepEqual(afterEditor.conflicts, []);

		// Guest deletion of an untouched file propagates.
		const afterDelete = mergeSnapshots(adopted, adopted, (() => { const g = { ...adopted }; delete g['nested/deep.rnx']; return g; })());
		assert.equal(afterDelete.merged['nested/deep.rnx'], undefined);
		assert.equal(afterDelete.merged['guest-new.rnx'], 'hi');
	});

	it('reports both-sides conflicts instead of resolving them silently', () => {
		const base = { 'main.rnx': 'v0', 'gone.rnx': 'g0' };
		const bothEdited = mergeSnapshots(base, { ...base, 'main.rnx': 'editor' }, { ...base, 'main.rnx': 'guest' });
		assert.equal(bothEdited.merged['main.rnx'], 'guest');
		assert.equal(bothEdited.conflicts.length, 1);
		assert.match(bothEdited.conflicts[0].detail, /main\.rnx.*both sides/);

		const deleteVsEdit = mergeSnapshots(base, { 'main.rnx': 'v0' }, { ...base, 'gone.rnx': 'guest-edit' });
		assert.equal(deleteVsEdit.merged['gone.rnx'], 'guest-edit');
		assert.equal(deleteVsEdit.conflicts.length, 1);
		assert.match(deleteVsEdit.conflicts[0].detail, /gone\.rnx.*deleted on one side and edited/);

		const converged = mergeSnapshots(base, base, base);
		assert.deepEqual(converged, { merged: base, conflicts: [] });
	});

	it('serializes a cloneable deep copy of the project root', () => {
		const p = createProject('demo');
		writeFile(p.root, '/notes.txt', 'hello');
		const serialized = serializeProject(p);
		assert.doesNotThrow(() => structuredClone(serialized));
		writeFile(p.root, '/notes.txt', 'changed after serialize');
		writeFile(p.root, '/later.txt', 'new');
		const again = serializeProject(p);
		assert.equal(again.root.children['notes.txt']?.kind, 'file');
		assert.notEqual(serialized.root, p.root);
		const flat = JSON.stringify(serialized);
		assert.ok(flat.includes('hello'));
		assert.ok(!flat.includes('changed after serialize'));
	});

	it('quotes shell arguments safely', () => {
		assert.equal(shellQuote('main.rnx'), `'main.rnx'`);
		assert.equal(shellQuote(`a'b.rnx`), `'a'\\''b.rnx'`);
	});
});

describe('fullos pins and status lines', () => {
	it('pins the alpine distro and the musl rnx probe targets', () => {
		assert.equal(DISTRO_URL, '/fullos/alpine.erofs');
		assert.equal(DISTRO_SHA256.length, 64);
		assert.equal(DISTRO_SIZE, 4046848);
		assert.ok(RNX_MUSL_LATEST_URL.endsWith('/rnx-aarch64-linux-musl.tar.gz'));
		assert.equal(RNX_GUEST_BIN, '/data/rnx/bin/rnx');
	});

	it('installs guest rnx directly from the GitHub release asset', () => {
		const cmd = installRnxCommand();
		assert.ok(cmd.includes(RNX_MUSL_LATEST_URL));
		assert.ok(!cmd.includes('install.sh'));
		assert.ok(!cmd.includes('--retry'));
		assert.ok(cmd.includes('tar -xzf'));
		assert.ok(cmd.includes('chmod +x /data/rnx/bin/rnx'));
	});

	it('installs matching stdlib sources from the GitHub release tag', () => {
		const url = rnxStdlibArchiveUrl('v0.5.0');
		assert.equal(
			url,
			'https://github.com/rovelstars/rasmalai/archive/refs/tags/v0.5.0.tar.gz'
		);
		const cmd = installRnxStdlibCommand('v0.5.0');
		assert.ok(cmd.includes(url));
		assert.ok(cmd.includes('/tmp/rnx-src/*/compiler/stdlib/src/.'));
		assert.ok(cmd.includes('/data/rnx/stdlib'));
		assert.equal(versionTagFromRnxVersion('rnx \x1b[38;5;141m0.5.0\x1b[0m\n'), 'v0.5.0');
		assert.equal(versionTagFromRnxVersion('garbage'), '');
	});

	it('drops the expected local package notice from guest stderr', () => {
		const stderr =
			'\x1b[38;5;216mwarning:\x1b[0m using local packages from /data/rnx/stdlib: @std/prelude@0.5.0\nreal error';
		assert.equal(stripLocalVendorWarning(stderr), 'real error');
		assert.equal(stripLocalVendorWarning('using local packages from /data/rnx/stdlib'), '');
	});

	it('maps boot states to popup status lines', () => {
		assert.equal(bootStatusLine('probing-support', ''), 'Checking browser support…');
		assert.equal(bootStatusLine('downloading-distro', '43%'), 'Downloading Alpine system… 43%');
		assert.equal(bootStatusLine('booting-kernel', ''), 'Booting kernel…');
		assert.equal(bootStatusLine('checking-rnx', ''), 'Checking for rnx in guest…');
		assert.equal(bootStatusLine('mounting-project', ''), 'Mounting your project…');
	});

	it('clamps pane sizes dynamically against container geometry', () => {
		assert.equal(clampTreeW(250.4, 800), 250);
		assert.equal(clampTreeW(10, 800), 10);
		assert.equal(clampTreeW(0, 800), 0);
		assert.equal(clampTreeW(9999, 800), 720);
		assert.equal(clampTreeW(900, 300), 220);
		assert.equal(clampTreeW(NaN, 800), 240);
		assert.equal(clampTermH(220, 900), 220);
		assert.equal(clampTermH(700, 900), 700);
		assert.equal(clampTermH(50, 900), 50);
		assert.equal(clampTermH(9999, 900), 820);
		assert.equal(clampTermH(100, 150), 70);
		assert.equal(parseStoredPx('300', 240), 300);
		assert.equal(parseStoredPx('junk', 240), 240);
		assert.equal(parseStoredPx('-5', 240), 240);
		assert.equal(parseStoredPx(null, 240), 240);
	});

	it('filters quick-open files and wraps active movement', () => {
		assert.deepEqual(filterFiles(['main.rnx', 'lib/util.rnx', 'notes.txt'], 'util'), ['lib/util.rnx']);
		assert.deepEqual(filterFiles(['main.rnx', 'lib/util.rnx'], 'lib util'), ['lib/util.rnx']);
		assert.equal(filterFiles(['a.rnx'], '').length, 1);
		assert.equal(moveActive(0, -1, 3), 2);
		assert.equal(moveActive(2, 1, 3), 0);
	});

	it('validates wisp urls', () => {
		assert.ok(validateWispUrl('wss://wisp.example.com/').ok);
		assert.ok(validateWispUrl('ws://127.0.0.1:18080').ok);
		assert.ok(!validateWispUrl('ws://wisp.example.com/').ok);
		assert.ok(!validateWispUrl('https://example.com').ok);
		assert.ok(!validateWispUrl('not a url').ok);
		assert.ok(!validateWispUrl('').ok);
	});

	it('seeds net mode from env only when no stored setting exists', () => {
		assert.equal(seedSettingsFromEnv('wss://env.example/').netMode, 'wisp');
		assert.equal(seedSettingsFromEnv(DEFAULT_WISP_URL).wispUrl, 'wss://wisp.rovelstars.com/');
		assert.equal(seedSettingsFromEnv(undefined).netMode, 'off');
		const storage = {
			getItem: () => JSON.stringify({ ...DEFAULT_SETTINGS, ramMiB: 2048, netMode: 'off' })
		};
		const loaded = loadSettings(storage as Storage, undefined, 'wss://env.example/');
		assert.equal(loaded.ramMiB, 2048);
		assert.equal(loaded.netMode, 'off');
	});

	it('sanitizes stored settings and caps ram by device memory', () => {
		assert.deepEqual(sanitizeSettings({ os: 'plan9', ramMiB: 999, netMode: 'wisp', wispUrl: 'http://x' }), {
			...DEFAULT_SETTINGS
		});
		assert.equal(capRamByDevice(4096, 2), 2048);
		assert.equal(capRamByDevice(4096, 1), 1024);
		assert.equal(capRamByDevice(512, 0.5), 512);
		assert.equal(capRamByDevice(2048, undefined), 2048);
	});

	it('assesses data disk corruption for quarantine', async () => {
		const { assessDataDisk, assessRootfsOverlay, wipeDbNames, assertWipeSafe, withTimeout, DATA_DISK_DB } =
			await import('../src/lib/playground/fullos/storage.ts');
		const ok = {
			exists: true,
			identity: 'rasmalai-pg-data-v1 size=4294967296 bs=4096',
			initialized: true,
			blockCount: 547,
			sampleBadLength: false,
			maxKey: 900000
		};
		assert.equal(assessDataDisk(ok).reset, false);
		assert.equal(assessDataDisk({ ...ok, exists: false, identity: undefined, blockCount: 0 }).reset, false);
		assert.ok(assessDataDisk({ ...ok, identity: undefined }).reset);
		assert.ok(assessDataDisk({ ...ok, identity: 'garbage' }).reset);
		assert.ok(assessDataDisk({ ...ok, identity: 'rasmalai-pg-data-v1 size=999999999 bs=4096' }).reset);
		assert.ok(assessDataDisk({ ...ok, identity: 'rasmalai-pg-data-v1 size=4294967296 bs=4096 moved=opfs' }).reset);
		assert.ok(assessDataDisk({ ...ok, blockCount: 0 }).reset);
		assert.ok(assessDataDisk({ ...ok, sampleBadLength: true }).reset);
		assert.ok(assessDataDisk({ ...ok, maxKey: 2000000 }).reset);
		const small = { ...ok, identity: 'rasmalai-pg-data-v1 size=1073741824 bs=4096', maxKey: 100 };
		assert.equal(assessDataDisk(small).reset, false);
		assert.equal(
			assessRootfsOverlay(
				{ exists: true, identity: 'x', initialized: true, blockCount: 3, sampleBadLength: false, maxKey: 10 },
				4046848
			).reset,
			false
		);
		assert.ok(
			assessRootfsOverlay(
				{ exists: true, identity: undefined, initialized: true, blockCount: 3, sampleBadLength: false },
				4046848
			).reset
		);
		assert.ok(
			assessRootfsOverlay(
				{ exists: true, identity: 'x', initialized: true, blockCount: 3, sampleBadLength: true },
				4046848
			).reset
		);
		assert.ok(
			assessRootfsOverlay(
				{ exists: true, identity: 'x', initialized: true, blockCount: 3, sampleBadLength: false, maxKey: 5000 },
				4046848
			).reset
		);
		assert.deepEqual(wipeDbNames('alpine', 'system'), ['kwdisk:rasmalai-pg-rootfs-alpine']);
		assert.deepEqual(wipeDbNames('debian', 'data'), [DATA_DISK_DB]);
		assert.deepEqual(wipeDbNames('alpine', 'factory'), [
			'kwdisk:rasmalai-pg-rootfs-alpine',
			'kwdisk:rasmalai-pg-data-v1'
		]);
		for (const scope of ['system', 'data', 'factory'] as const) {
			assert.ok(!wipeDbNames('alpine', scope).includes('rnx-engine'));
			assert.doesNotThrow(() => assertWipeSafe('alpine', scope));
		}
		assert.equal(await withTimeout('t', 1000, Promise.resolve(42)), 42);
		await assert.rejects(withTimeout('never', 20, new Promise(() => undefined)), /Timed out/);
	});

	it('allocates monotonic terminal numbers and removes tabs', () => {
		const a = allocateTab([], 1, 0);
		assert.deepEqual(a.tab, { id: 's1', num: 1, gen: 0, exited: false });
		const b = allocateTab([a.tab], a.nextSeq, 0);
		assert.equal(b.tab.num, 2);
		const removed = removeTab([a.tab, b.tab], 's1', 's1');
		assert.deepEqual(removed.tabs.map((t) => t.id), ['s2']);
		assert.equal(removed.activeId, 's2');
		const emptied = removeTab([a.tab], 's1', 's1');
		assert.equal(emptied.activeId, null);
		assert.equal(cycleTab([a.tab, b.tab], 's1', 1), 's2');
		assert.equal(cycleTab([a.tab, b.tab], 's1', -1), 's2');
		assert.equal(cycleTab([], null, 1), null);
		assert.deepEqual(markExited([a.tab], 's1', 0)[0].exited, true);
	});

	it('never lets a stale-generation exit act on the recreated tab', () => {
		const old = allocateTab([], 1, 0).tab;
		// Session destroyed and recreated: the id sequence keeps climbing while
		// the display number restarts at 1 and the generation bumps.
		const recreated = allocateTab([], 2, 1);
		assert.equal(recreated.tab.id, 's2');
		assert.notEqual(recreated.tab.id, old.id);
		assert.equal(recreated.tab.num, 1);
		assert.equal(recreated.tab.gen, 1);

		// Even if an id were reused, the generation guard rejects the old exit.
		const sameIdNewGen = { ...old, gen: 1, exited: false };
		assert.equal(hasCurrentTab([sameIdNewGen], 's1', 0), false);
		assert.equal(hasCurrentTab([sameIdNewGen], 's1', 1), true);
		assert.equal(exitTarget([sameIdNewGen], 's1', 0), undefined);
		assert.equal(markExited([sameIdNewGen], 's1', 0)[0].exited, false);

		// A duplicate exit for the current generation is also rejected, so the
		// exit grace timer is only ever armed once per tab.
		const exited = markExited([sameIdNewGen], 's1', 1);
		assert.equal(exited[0].exited, true);
		assert.equal(exitTarget(exited, 's1', 1), undefined);
	});

	it('classifies ready and failure states', () => {
		assert.ok(isReadyState('ready-no-rnx'));
		assert.ok(isReadyState('ready-with-rnx'));
		assert.ok(!isReadyState('booting-kernel'));
		assert.ok(isBootFailureState('unsupported'));
		assert.ok(isBootFailureState('error'));
		assert.ok(!isBootFailureState('ready-no-rnx'));
	});
});
