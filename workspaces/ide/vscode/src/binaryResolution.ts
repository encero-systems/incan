import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';

export type BinaryResolutionSource = 'setting' | 'home' | 'companion' | 'path';

export interface BinaryResolution {
    name: string;
    command: string;
    source: BinaryResolutionSource;
    settingKey?: string;
    exists?: boolean;
    executable?: boolean;
    symlinkTarget?: string;
    warnings: string[];
}

export interface ResolveBinaryOptions {
    binaryName: string;
    settingKey: string;
    configuredPath: string;
    pathEnv?: string;
}

/**
 * The file name of a program on this host: `NAME.exe` on Windows, `NAME` elsewhere. The toolchain ships executables,
 * never command scripts, and Node starts a `.cmd` or `.bat` file only through a shell, so no other suffix is a program.
 */
export function programFileName(name: string): string {
    return process.platform === 'win32' ? `${name}.exe` : name;
}

/**
 * The compiler in the installed home: `bin/incan` below `INCAN_HOME`, or below `~/.incan` when it is unset, as the
 * installer places it. Undefined when that file is not an executable.
 */
export function findHomeBinary(binaryName: string): string | undefined {
    const home = process.env.INCAN_HOME || path.join(os.homedir(), '.incan');
    const candidate = path.join(home, 'bin', programFileName(binaryName));
    return isExecutableFile(candidate) ? candidate : undefined;
}

export function pathHasShellSyntax(value: string): boolean {
    return value.startsWith('~') || value.includes('$') || value.includes('`');
}

export function isExecutableFile(value: string): boolean {
    try {
        const stat = fs.statSync(value);
        if (!stat.isFile()) {
            return false;
        }
        if (process.platform === 'win32') {
            return true;
        }
        fs.accessSync(value, fs.constants.X_OK);
        return true;
    } catch {
        return false;
    }
}

export function readSymlinkTarget(value: string): string | undefined {
    try {
        if (fs.lstatSync(value).isSymbolicLink()) {
            return fs.readlinkSync(value);
        }
    } catch {
        return undefined;
    }
    return undefined;
}

export function commandCandidates(dir: string, command: string): string[] {
    return [path.join(dir, programFileName(command))];
}

export function findOnPath(command: string, pathEnv = process.env.PATH): string | undefined {
    if (!pathEnv) {
        return undefined;
    }
    for (const dir of pathEnv.split(path.delimiter)) {
        for (const candidate of commandCandidates(dir, command)) {
            if (isExecutableFile(candidate)) {
                return candidate;
            }
        }
    }
    return undefined;
}

function hasPathSeparator(value: string): boolean {
    return value.includes('/') || value.includes('\\');
}

export function enrichPathStatus(resolution: BinaryResolution, pathEnv?: string): BinaryResolution {
    const command = resolution.command;
    const concretePath = hasPathSeparator(command) || path.isAbsolute(command)
        ? command
        : findOnPath(command, pathEnv);

    if (!concretePath) {
        return {
            ...resolution,
            exists: false,
            executable: false,
            warnings: [
                ...resolution.warnings,
                `${resolution.name} was not found on PATH.`,
            ],
        };
    }

    const exists = fs.existsSync(concretePath);
    const executable = isExecutableFile(concretePath);
    const warnings = [...resolution.warnings];
    if (!exists) {
        warnings.push(`${resolution.name} path does not exist: ${concretePath}`);
    } else if (!executable) {
        warnings.push(`${resolution.name} path is not executable: ${concretePath}`);
    }

    return {
        ...resolution,
        command: concretePath,
        exists,
        executable,
        symlinkTarget: readSymlinkTarget(concretePath),
        warnings,
    };
}

/**
 * A configured path as the program it names: on Windows a path without an extension that does not exist names the
 * `.exe` beside it when that file exists. Every other path, and every path on other hosts, is returned unchanged.
 */
export function configuredProgram(configuredPath: string): string {
    if (process.platform !== 'win32' || !configuredPath || path.extname(configuredPath) !== '') {
        return configuredPath;
    }
    const program = programFileName(configuredPath);
    return !fs.existsSync(configuredPath) && fs.existsSync(program) ? program : configuredPath;
}

export function resolveBinary(options: ResolveBinaryOptions): BinaryResolution {
    const configuredPath = configuredProgram(options.configuredPath.trim());

    if (configuredPath) {
        const warnings = pathHasShellSyntax(configuredPath)
            ? [`${options.settingKey} is a literal executable path; shell syntax is not expanded: ${configuredPath}`]
            : [];
        return enrichPathStatus({
            name: options.binaryName,
            command: configuredPath,
            source: 'setting',
            settingKey: options.settingKey,
            warnings,
        }, options.pathEnv);
    }

    if (options.binaryName === 'incan-lsp') {
        const compiler = findOnPath('incan', options.pathEnv);
        if (compiler) {
            // A PATH entry may be a symlink into a release's bin directory.
            const directories = [path.dirname(compiler), path.dirname(fs.realpathSync(compiler))];
            for (const directory of directories) {
                const companion = commandCandidates(directory, 'incan-lsp').find(isExecutableFile);
                if (companion) {
                    return enrichPathStatus({
                        name: options.binaryName,
                        command: companion,
                        source: 'companion',
                        warnings: [],
                    }, options.pathEnv);
                }
            }
        }
    }

    const homeBinary = options.binaryName === 'incan-lsp' ? undefined : findHomeBinary(options.binaryName);
    if (homeBinary) {
        return enrichPathStatus({
            name: options.binaryName,
            command: homeBinary,
            source: 'home',
            warnings: [],
        }, options.pathEnv);
    }

    return enrichPathStatus({
        name: options.binaryName,
        command: options.binaryName,
        source: 'path',
        warnings: [],
    }, options.pathEnv);
}

export function formatResolution(resolution: BinaryResolution): string[] {
    const lines = [
        `${resolution.name}: ${resolution.command}`,
        `  source: ${resolution.source}`,
    ];
    if (resolution.settingKey) {
        lines.push(`  setting: ${resolution.settingKey}`);
    }
    lines.push(`  exists: ${resolution.exists ?? 'unknown'}`);
    lines.push(`  executable: ${resolution.executable ?? 'unknown'}`);
    if (resolution.symlinkTarget) {
        lines.push(`  symlink target: ${resolution.symlinkTarget}`);
    }
    for (const warning of resolution.warnings) {
        lines.push(`  warning: ${warning}`);
    }
    return lines;
}

export function formatDoctorReport(compiler: BinaryResolution, lsp: BinaryResolution): string[] {
    return [
        'Incan toolchain doctor',
        '======================',
        '',
        'Resolved binaries:',
        ...formatResolution(compiler),
        ...formatResolution(lsp),
        '',
        'Recovery:',
        '  - Install incan and incan-lsp from the same release beside each other on PATH.',
        '  - To build from source: incan build loaves/toolchain/incan-lsp --profile release.',
        '  - Leave incan.lsp.path and incan.compiler.path empty unless you need fixed binaries.',
        '  - Use literal executable paths; $HOME and ~ are not expanded in settings.',
        '  - Reload VS Code/Cursor after rebuilding or changing paths.',
    ];
}
