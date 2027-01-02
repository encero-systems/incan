import * as assert from 'assert/strict';
import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';
import test from 'node:test';

import {
    BinaryResolution,
    commandCandidates,
    configuredProgram,
    findHomeBinary,
    formatDoctorReport,
    resolveBinary,
} from './binaryResolution';

function tempRoot(): string {
    return fs.mkdtempSync(path.join(os.tmpdir(), 'incan-vscode-resolution-'));
}

// Every test starts with an empty installed home, never the one of the machine running the tests.
process.env.INCAN_HOME = tempRoot();

/** Runs `body` with `INCAN_HOME` set to `home`, then restores the empty home. */
function withHome(home: string, body: () => void) {
    const previous = process.env.INCAN_HOME;
    process.env.INCAN_HOME = home;
    try {
        body();
    } finally {
        process.env.INCAN_HOME = previous;
    }
}

function writeExecutable(filePath: string) {
    fs.mkdirSync(path.dirname(filePath), { recursive: true });
    fs.writeFileSync(filePath, '#!/bin/sh\nexit 0\n');
    fs.chmodSync(filePath, 0o755);
}

function writePathCommand(dir: string, command: string): string {
    const candidate = commandCandidates(dir, command)[0];
    writeExecutable(candidate);
    return candidate;
}

test('findHomeBinary finds the compiler in the installed home and nothing in an empty one', () => {
    const home = tempRoot();
    withHome(home, () => assert.equal(findHomeBinary('incan'), undefined));
    const installed = path.join(home, 'bin', process.platform === 'win32' ? 'incan.exe' : 'incan');
    writeExecutable(installed);
    withHome(home, () => assert.equal(findHomeBinary('incan'), installed));
});

test('resolveBinary uses the configured path, then the installed home, then PATH', () => {
    const root = tempRoot();
    const home = path.join(root, 'home');
    const homeBinary = path.join(home, 'bin', process.platform === 'win32' ? 'incan.exe' : 'incan');
    const configuredBinary = path.join(root, 'configured', 'incan');
    const pathDir = path.join(root, 'path-bin');
    writeExecutable(homeBinary);
    writeExecutable(configuredBinary);
    const pathBinary = writePathCommand(pathDir, 'incan');
    // A build directory below a workspace is not looked at.
    writeExecutable(path.join(root, 'target', 'debug', 'incan'));
    const resolve = (configuredPath: string) => resolveBinary({
        binaryName: 'incan', settingKey: 'incan.compiler.path', configuredPath, pathEnv: pathDir,
    });

    withHome(home, () => {
        const configured = resolve(configuredBinary);
        assert.equal(configured.command, configuredBinary);
        assert.equal(configured.source, 'setting');
        assert.equal(configured.exists, true);
        assert.equal(configured.executable, true);
        assert.deepEqual(configured.warnings, []);

        const installed = resolve('');
        assert.equal(installed.command, homeBinary);
        assert.equal(installed.source, 'home');
    });
    const fromPath = resolve('');
    assert.equal(fromPath.command, pathBinary);
    assert.equal(fromPath.source, 'path');
});

test('resolveBinary uses the LSP beside PATH incan before other PATH servers', () => {
    const root = tempRoot();
    const pathDir = path.join(root, 'path-bin');
    const otherServer = path.join(root, 'target', 'debug', 'incan-lsp');
    writeExecutable(otherServer);
    writePathCommand(pathDir, 'incan-lsp');
    const releaseDir = path.join(root, 'release');
    writePathCommand(releaseDir, 'incan');
    const companion = writePathCommand(releaseDir, 'incan-lsp');

    const resolution = resolveBinary({
        binaryName: 'incan-lsp',
        settingKey: 'incan.lsp.path',
        configuredPath: '',
        pathEnv: [pathDir, releaseDir].join(path.delimiter),
    });

    assert.equal(resolution.command, companion);
    assert.equal(resolution.source, 'companion');

    // A setting always selects the requested server, even beside a different PATH compiler.
    const configured = resolveBinary({
        binaryName: 'incan-lsp', settingKey: 'incan.lsp.path', configuredPath: otherServer,
        pathEnv: releaseDir,
    });
    assert.equal(configured.command, otherServer);
    assert.equal(configured.source, 'setting');

    // Without an executable companion, fall through to the standalone PATH server.
    fs.unlinkSync(companion);
    fs.mkdirSync(companion);
    const fallback = resolveBinary({
        binaryName: 'incan-lsp', settingKey: 'incan.lsp.path', configuredPath: '',
        pathEnv: [pathDir, releaseDir].join(path.delimiter),
    });
    assert.equal(fallback.command, commandCandidates(pathDir, 'incan-lsp')[0]);
    assert.equal(fallback.source, 'path');

    // A symlinked compiler can still discover its release's companion server.
    fs.rmdirSync(companion);
    writeExecutable(companion);
    const linkDir = path.join(root, 'links');
    fs.mkdirSync(linkDir);
    if (process.platform === 'win32') {
        // A file link needs Developer Mode or elevation on Windows; a junction to the release's folder needs neither.
        const junction = path.join(linkDir, 'release');
        fs.symlinkSync(releaseDir, junction, 'junction');
        const joined = resolveBinary({
            binaryName: 'incan-lsp', settingKey: 'incan.lsp.path', configuredPath: '',
            pathEnv: junction,
        });
        assert.equal(fs.realpathSync(joined.command), fs.realpathSync(companion));
        assert.equal(joined.source, 'companion');
        return;
    }
    fs.symlinkSync(commandCandidates(releaseDir, 'incan')[0], commandCandidates(linkDir, 'incan')[0]);
    const linked = resolveBinary({
        binaryName: 'incan-lsp', settingKey: 'incan.lsp.path', configuredPath: '',
        pathEnv: linkDir,
    });
    assert.equal(linked.command, fs.realpathSync(companion));
    assert.equal(linked.source, 'companion');
});

/** Runs `body` with `process.platform` reading `platform`, then restores the host's value. */
function onPlatform(platform: NodeJS.Platform, body: () => void) {
    const host = Object.getOwnPropertyDescriptor(process, 'platform');
    assert.ok(host);
    Object.defineProperty(process, 'platform', { ...host, value: platform });
    try {
        body();
    } finally {
        Object.defineProperty(process, 'platform', host);
    }
}

test('on Windows the installed home, a PATH entry and a configured path are found by their .exe names', () => {
    onPlatform('win32', () => {
        const root = tempRoot();
        const homeBinary = path.join(root, 'bin', 'incan.exe');
        writeExecutable(homeBinary);
        withHome(root, () => {
            const installed = resolveBinary({
                binaryName: 'incan', settingKey: 'incan.compiler.path', configuredPath: '', pathEnv: '',
            });
            assert.equal(installed.command, homeBinary);
            assert.equal(installed.source, 'home');
        });

        // npm's `.cmd` shim is not a program Node can start without a shell; the `.exe` later on PATH is chosen.
        const shims = path.join(root, 'shims');
        writeExecutable(path.join(shims, 'incan-lsp.cmd'));
        const programs = path.join(root, 'programs');
        writeExecutable(path.join(programs, 'incan-lsp.exe'));
        const server = resolveBinary({
            binaryName: 'incan-lsp', settingKey: 'incan.lsp.path', configuredPath: '',
            pathEnv: [shims, programs].join(path.delimiter),
        });
        assert.equal(server.command, path.join(programs, 'incan-lsp.exe'));
        assert.equal(server.source, 'path');
        const shimOnly = resolveBinary({
            binaryName: 'incan-lsp', settingKey: 'incan.lsp.path', configuredPath: '',
            pathEnv: shims,
        });
        assert.equal(shimOnly.exists, false);

        const configured = resolveBinary({
            binaryName: 'incan', settingKey: 'incan.compiler.path',
            configuredPath: path.join(root, 'bin', 'incan'), pathEnv: '',
        });
        assert.equal(configured.command, homeBinary);
        assert.equal(configured.exists, true);
        assert.deepEqual(configured.warnings, []);
    });
});

test('a configured path is used as written on other hosts and when it names an existing file', () => {
    const root = tempRoot();
    const bare = path.join(root, 'incan');
    writeExecutable(`${bare}.exe`);
    onPlatform('linux', () => assert.equal(configuredProgram(bare), bare));
    writeExecutable(bare);
    onPlatform('win32', () => assert.equal(configuredProgram(bare), bare));
    onPlatform('win32', () => assert.equal(configuredProgram(`${bare}.cmd`), `${bare}.cmd`));
});

test('resolveBinary falls back to PATH when no setting or installed home binary exists', () => {
    const root = tempRoot();
    const pathDir = path.join(root, 'path-bin');
    const pathBinary = writePathCommand(pathDir, 'incan');

    const resolution = resolveBinary({
        binaryName: 'incan',
        settingKey: 'incan.compiler.path',
        configuredPath: '',
        pathEnv: pathDir,
    });

    assert.equal(resolution.command, pathBinary);
    assert.equal(resolution.source, 'path');
    assert.equal(resolution.exists, true);
    assert.equal(resolution.executable, true);
});

test('resolveBinary reports shell syntax and missing configured paths', () => {
    const resolution = resolveBinary({
        binaryName: 'incan-lsp',
        settingKey: 'incan.lsp.path',
        configuredPath: '~/dev/incan/target/debug/incan-lsp',
        pathEnv: '',
    });

    assert.equal(resolution.source, 'setting');
    assert.equal(resolution.exists, false);
    assert.equal(resolution.executable, false);
    assert.match(resolution.warnings.join('\n'), /literal executable path/);
    assert.match(resolution.warnings.join('\n'), /path does not exist/);
});

test('formatDoctorReport includes resolved binaries and release recovery', () => {
    const compiler: BinaryResolution = {
        name: 'incan',
        command: '/tmp/incan',
        source: 'path',
        exists: true,
        executable: true,
        warnings: [],
    };
    const lsp: BinaryResolution = {
        name: 'incan-lsp',
        command: '/tmp/incan-lsp',
        source: 'setting',
        settingKey: 'incan.lsp.path',
        exists: false,
        executable: false,
        warnings: ['incan-lsp path does not exist: /tmp/incan-lsp'],
    };

    const report = formatDoctorReport(compiler, lsp).join('\n');

    assert.match(report, /Incan toolchain doctor/);
    assert.match(report, /Install incan and incan-lsp from the same release/);
    assert.match(report, /source: setting/);
    assert.match(report, /warning: incan-lsp path does not exist/);
    assert.doesNotMatch(report, /cargo/i);
});
