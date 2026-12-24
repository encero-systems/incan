import * as assert from 'assert/strict';
import { readFileSync } from 'fs';
import { join } from 'path';
import { runInNewContext } from 'vm';
import test from 'node:test';

test('Run File and Type Check Only select their respective compiler subcommands', async () => {
    const callbacks = new Map<string, (uri: { fsPath: string }) => Promise<void>>();
    const commands: string[] = [];
    const vscode = {
        commands: {
            registerCommand: (id: string, callback: (uri: { fsPath: string }) => Promise<void>) =>
                callbacks.set(id, callback),
        },
        window: {
            createOutputChannel: () => ({ appendLine() {} }),
            createTerminal: () => ({ show() {}, sendText: (command: string) => commands.push(command) }),
        },
        workspace: {
            getConfiguration: () => ({ get: (name: string) => name === 'lsp.enabled' ? false : '' }),
            textDocuments: [],
        },
    };
    const exports: typeof import('./extension') = {} as typeof import('./extension');
    runInNewContext(readFileSync(join(__dirname, 'extension.js'), 'utf8'), {
        exports,
        require: (name: string) => {
            if (name === 'vscode') return vscode;
            if (name === 'vscode-languageclient/node') return {};
            if (name === './binaryResolution') {
                return { resolveBinary: () => ({ command: '/test tools/incan', warnings: [] }) };
            }
            return require(name);
        },
    });
    const context = { subscriptions: [] } as unknown as Parameters<typeof exports.activate>[0];
    exports.activate(context);
    for (const id of ['incan.runFile', 'incan.checkFile']) {
        const run = callbacks.get(id);
        assert.ok(run, id);
        await run({ fsPath: '/test project/main.incn' });
    }

    assert.deepEqual(commands, [
        '"/test tools/incan" run "/test project/main.incn"',
        '"/test tools/incan" check "/test project/main.incn"',
    ]);
});
