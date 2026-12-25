import * as assert from 'assert/strict';
import { spawnSync } from 'child_process';
import { readFileSync } from 'fs';
import { join } from 'path';
import { runInNewContext } from 'vm';
import test from 'node:test';

interface RecordedExecution {
    process: string;
    args: string[];
    options: { cwd?: string };
}

interface RecordedTask {
    definition: { type: string; command: string; file: string };
    name: string;
    execution: RecordedExecution;
}

/** Loads the compiled extension against a stand-in `vscode` and returns its registered commands and started tasks. */
function loadExtension(compiler: string) {
    const callbacks = new Map<string, (uri: { fsPath: string }) => Promise<void>>();
    const tasks: RecordedTask[] = [];
    const terminals: string[] = [];
    class ProcessExecution {
        constructor(public process: string, public args: string[], public options: { cwd?: string }) {}
    }
    class Task {
        presentationOptions = {};
        constructor(
            public definition: RecordedTask['definition'],
            public scope: unknown,
            public name: string,
            public source: string,
            public execution: RecordedExecution,
        ) {}
    }
    const vscode = {
        commands: {
            registerCommand: (id: string, callback: (uri: { fsPath: string }) => Promise<void>) =>
                callbacks.set(id, callback),
        },
        window: {
            createOutputChannel: () => ({ appendLine() {} }),
            createTerminal: (name: string) => terminals.push(name),
            showErrorMessage: (message: string) => assert.fail(message),
        },
        workspace: {
            getConfiguration: () => ({ get: (name: string) => name === 'lsp.enabled' ? false : '' }),
            getWorkspaceFolder: () => undefined,
            textDocuments: [],
        },
        Uri: { file: (fsPath: string) => ({ fsPath }) },
        ProcessExecution,
        Task,
        TaskScope: { Workspace: 2 },
        TaskRevealKind: { Always: 1 },
        TaskPanelKind: { New: 3 },
        tasks: { executeTask: async (task: RecordedTask) => tasks.push(task) },
    };
    const exports: typeof import('./extension') = {} as typeof import('./extension');
    runInNewContext(readFileSync(join(__dirname, 'extension.js'), 'utf8'), {
        exports,
        require: (name: string) => {
            if (name === 'vscode') return vscode;
            if (name === 'vscode-languageclient/node') return {};
            if (name === './binaryResolution') {
                return { resolveBinary: () => ({ command: compiler, warnings: [] }) };
            }
            return require(name);
        },
    });
    const context = { subscriptions: [] } as unknown as Parameters<typeof exports.activate>[0];
    exports.activate(context);
    return { callbacks, tasks, terminals };
}

/** A copy made in this context: values built inside the extension's context have that context's prototypes. */
function plain<T>(value: T): T {
    return JSON.parse(JSON.stringify(value));
}

test('Run File and Type Check Only start their subcommands as an argument list', async () => {
    const { callbacks, tasks, terminals } = loadExtension('/test tools/incan');
    for (const id of ['incan.runFile', 'incan.checkFile']) {
        const run = callbacks.get(id);
        assert.ok(run, id);
        await run({ fsPath: '/test project/main.incn' });
    }

    assert.deepEqual(terminals, []);
    const started = tasks.map(task => [task.execution.process, task.execution.args, task.execution.options.cwd]);
    assert.deepEqual(plain(started), [
        ['/test tools/incan', ['run', '/test project/main.incn'], '/test project'],
        ['/test tools/incan', ['check', '/test project/main.incn'], '/test project'],
    ]);
    assert.deepEqual(plain(tasks.map(task => task.definition)), [
        { type: 'incan', command: 'run', file: '/test project/main.incn' },
        { type: 'incan', command: 'check', file: '/test project/main.incn' },
    ]);
});

test('a file name that a shell would expand reaches the program as one argument', async () => {
    const hostile = '/test project/a$(touch pwned)`id`" & echo; \'x\' %PATH%.incn';
    const { callbacks, tasks } = loadExtension(process.execPath);
    const run = callbacks.get('incan.runFile');
    assert.ok(run);
    await run({ fsPath: hostile });

    const [task] = tasks;
    assert.deepEqual(plain(task.execution.args), ['run', hostile]);
    // Start the program the way a process execution does, with the list and no shell, and read back its arguments.
    const echo = 'process.stdout.write(JSON.stringify(process.argv.slice(1)))';
    const started = spawnSync(task.execution.process, ['-e', echo, ...task.execution.args], { encoding: 'utf8' });
    assert.equal(started.status, 0, started.stderr);
    assert.deepEqual(JSON.parse(started.stdout), ['run', hostile]);
});
