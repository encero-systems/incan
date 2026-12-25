/**
 * Incan Language Extension for VS Code / Cursor
 * 
 * Provides:
 * - Syntax highlighting (via TextMate grammar)
 * - LSP integration for real-time diagnostics, hover, and go-to-definition
 * - Run/Check commands for Incan files, started as tasks with an argument list
 */

import * as path from 'path';
import * as vscode from 'vscode';
import {
    LanguageClient,
    LanguageClientOptions,
    ServerOptions,
    TransportKind,
} from 'vscode-languageclient/node';
import {
    BinaryResolution,
    formatDoctorReport,
    formatResolution,
    resolveBinary,
} from './binaryResolution';

let client: LanguageClient | undefined;
let outputChannel: vscode.OutputChannel;

function resolveConfiguredBinary(binaryName: string, settingName: 'compiler.path' | 'lsp.path'): BinaryResolution {
    const config = vscode.workspace.getConfiguration('incan');
    const configuredPath = config.get<string>(settingName, '').trim();
    const settingKey = `incan.${settingName}`;
    return resolveBinary({
        binaryName,
        settingKey,
        configuredPath,
    });
}

function getCompilerResolution(): BinaryResolution {
    return resolveConfiguredBinary('incan', 'compiler.path');
}

function getLspResolution(): BinaryResolution {
    return resolveConfiguredBinary('incan-lsp', 'lsp.path');
}

function logResolution(resolution: BinaryResolution) {
    for (const line of formatResolution(resolution)) {
        outputChannel.appendLine(line);
    }
}

function warnForResolution(resolution: BinaryResolution) {
    if (resolution.warnings.length === 0) {
        return;
    }
    vscode.window.showWarningMessage(`Incan ${resolution.name} setup issue: ${resolution.warnings[0]}`);
}

function writeDoctorReport() {
    const compiler = getCompilerResolution();
    const lsp = getLspResolution();
    for (const line of formatDoctorReport(compiler, lsp)) {
        outputChannel.appendLine(line);
    }
}

async function showDoctor() {
    outputChannel.clear();
    writeDoctorReport();
    outputChannel.show(true);
}

function getFileToRun(uri?: vscode.Uri): string | undefined {
    // If URI provided (from explorer context menu), use it
    if (uri) {
        return uri.fsPath;
    }
    // Otherwise use active editor
    const editor = vscode.window.activeTextEditor;
    if (editor && (editor.document.languageId === 'incan' || 
                   editor.document.fileName.endsWith('.incn') ||
                   editor.document.fileName.endsWith('.incan'))) {
        return editor.document.fileName;
    }
    return undefined;
}

/**
 * Starts `incan SUBCOMMAND FILE` as a task in the file's directory. The compiler and the file reach the program as an
 * argument list, never as shell text, so a file name is one argument on every host and in every terminal shell.
 */
async function runCompilerTask(subcommand: 'run' | 'check', label: string, uri?: vscode.Uri) {
    const filePath = getFileToRun(uri);
    if (!filePath) {
        vscode.window.showErrorMessage(`No Incan file to ${subcommand}. Open an .incn file first.`);
        return;
    }

    // Save the file before the compiler reads it
    const doc = vscode.workspace.textDocuments.find(d => d.fileName === filePath);
    if (doc?.isDirty) {
        await doc.save();
    }

    const compiler = getCompilerResolution();
    warnForResolution(compiler);
    const execution = new vscode.ProcessExecution(compiler.command, [subcommand, filePath], {
        cwd: path.dirname(filePath),
    });
    const scope = vscode.workspace.getWorkspaceFolder(vscode.Uri.file(filePath)) ?? vscode.TaskScope.Workspace;
    const task = new vscode.Task(
        { type: 'incan', command: subcommand, file: filePath },
        scope,
        `${label}: ${path.basename(filePath)}`,
        'incan',
        execution,
    );
    task.presentationOptions = { reveal: vscode.TaskRevealKind.Always, panel: vscode.TaskPanelKind.New };
    await vscode.tasks.executeTask(task);
}

async function runIncanFile(uri?: vscode.Uri) {
    await runCompilerTask('run', 'Incan', uri);
}

async function checkIncanFile(uri?: vscode.Uri) {
    await runCompilerTask('check', 'Incan Check', uri);
}

export function activate(context: vscode.ExtensionContext) {
    outputChannel = vscode.window.createOutputChannel('Incan');
    
    // Register run/check commands
    context.subscriptions.push(
        vscode.commands.registerCommand('incan.runFile', runIncanFile),
        vscode.commands.registerCommand('incan.checkFile', checkIncanFile),
        vscode.commands.registerCommand('incan.doctor', showDoctor)
    );

    const config = vscode.workspace.getConfiguration('incan');
    const lspEnabled = config.get<boolean>('lsp.enabled', true);

    if (!lspEnabled) {
        outputChannel.appendLine('Incan LSP is disabled');
        return;
    }

    const server = getLspResolution();
    const compiler = getCompilerResolution();
    outputChannel.appendLine('Incan extension binary resolution');
    outputChannel.appendLine('================================');
    logResolution(server);
    logResolution(compiler);
    warnForResolution(server);

    // Server options - run the LSP binary
    const serverOptions: ServerOptions = {
        run: {
            command: server.command,
            transport: TransportKind.stdio,
        },
        debug: {
            command: server.command,
            transport: TransportKind.stdio,
        },
    };

    // Client options
    const clientOptions: LanguageClientOptions = {
        // Register for Incan files
        documentSelector: [
            { scheme: 'file', language: 'incan' },
            { scheme: 'untitled', language: 'incan' },
            { scheme: 'file', language: 'rust' },
        ],
        synchronize: {
            // Watch .incn files for changes
            fileEvents: vscode.workspace.createFileSystemWatcher('**/*.incn'),
        },
    };

    // Create and start the client
    client = new LanguageClient(
        'incanLanguageServer',
        'Incan Language Server',
        serverOptions,
        clientOptions
    );

    // Start the client (also launches the server)
    client.start().then(() => {
        console.log('Incan Language Server started');
    }).catch((error) => {
        console.error('Failed to start Incan Language Server:', error);
        vscode.window.showWarningMessage(
            `Incan LSP failed to start. Make sure 'incan-lsp' is installed and in your PATH. ` +
            `You can also set the path in settings (incan.lsp.path).`
        );
    });

    // Register the client for disposal
    context.subscriptions.push({
        dispose: () => {
            if (client) {
                client.stop();
            }
        }
    });
}

export function deactivate(): Thenable<void> | undefined {
    if (!client) {
        return undefined;
    }
    return client.stop();
}
