/**
 * `omni mcp` e2e tests: the MCP stdio server driven by the official
 * `@modelcontextprotocol/client` SDK.
 *
 * Each test creates a fresh temporary workspace, spawns `omni mcp --root-dir
 * <dir>` via {@link connectMcp}, exercises one or more tools, then lets the
 * harness disconnect automatically. Tests are deliberately isolated — no shared
 * state leaks between them via the process or workspace.
 */

import { spawnSync } from "node:child_process";
import { normalize } from "node:path";

import type { Client } from "@modelcontextprotocol/client";
import { describe, expect, it } from "vitest";

import {
    connectMcp,
    makeWorkspace,
    mixedProjectConfigsSpec,
    mutualRecursionGeneratorSpec,
    nestedGeneratorSpec,
    runOmni,
    scaffoldGeneratorSpec,
    selfRecursiveGeneratorSpec,
    singleProjectSpec,
    type WorkspaceSpec,
} from "@/harness";

import { cleanPath } from "./utils";

const BUILTIN_DISCOVERY_SUPPORTED = process.platform !== "darwin";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/** One entry of the `project_list` result. */
interface ProjectListEntry {
    name: string;
    path: string;
    base: boolean;
    discovered: boolean;
}

/** The return type of `client.callTool()`. */
type CallToolResult = Awaited<ReturnType<Client["callTool"]>>;

/**
 * Assert a tool result is not an error and return its structured content cast
 * to `T`. Tools that fail at the protocol level throw instead of populating
 * `isError`, so this only guards against the rare case where a tool returns
 * `is_error: true` in its payload.
 */
function getContent<T>(result: CallToolResult): T {
    if (result.isError) {
        throw new Error(
            `Tool returned an error result: ${JSON.stringify(result)}`,
        );
    }
    if (!result.structuredContent) {
        throw new Error(
            `Tool result has no structuredContent: ${JSON.stringify(result)}`,
        );
    }
    return result.structuredContent as unknown as T;
}

/**
 * A workspace with a generator that appends a Tera-rendered entry after a
 * sentinel line in a workspace-level file (`@root/registry.txt`). This is the
 * minimal fixture needed to exercise the read-modify-write race: without the
 * workspace lock, concurrent runs would each read the original file and the
 * last writer would overwrite the other's entry.
 */
function appendGeneratorSpec(): WorkspaceSpec {
    return {
        workspace: {
            projects: ["**"],
            generators: [{ source: "local", path: "generators/**" }],
        },
        projects: {
            "generators/appender/generator.omni.yaml": {
                name: "appender",
                inputs: [
                    {
                        type: "string",
                        name: "entry",
                        message: "What to append?",
                    },
                ],
                // @workspace resolves to the workspace root, so this file is
                // shared across every generator run in the workspace.
                targets: { registry: "@workspace/registry.txt" },
                actions: [
                    {
                        type: "append-content",
                        target: "registry",
                        entries: [
                            {
                                pattern: "# ENTRIES",
                                content: "{{ inputs.entry }}",
                            },
                        ],
                    },
                ],
            },
        },
        files: {
            // Pre-seed the target file; append-content requires it to exist.
            "registry.txt": "# ENTRIES\n",
            ".omni/sources/generator/.keep": "",
        },
    };
}

/** Two-project workspace for filter / multi-project assertions. */
function twoProjectSpec(): WorkspaceSpec {
    return {
        workspace: { projects: ["**"] },
        projects: {
            alpha: {
                name: "alpha",
                tasks: { build: { exec: 'echo "alpha build"' } },
            },
            beta: {
                name: "beta",
                tasks: { build: { exec: 'echo "beta build"' } },
            },
        },
    };
}

/**
 * Two projects in separate top-level folders, with only `apps/**` registered,
 * so widening the `projects` globs makes `beta` discoverable.
 */
function splitLayoutSpec(): WorkspaceSpec {
    return {
        workspace: { projects: ["apps/**"] },
        projects: {
            "apps/alpha": {
                name: "alpha",
                tasks: { build: { exec: 'echo "alpha"' } },
            },
            "libs/beta": {
                name: "beta",
                tasks: { build: { exec: 'echo "beta"' } },
            },
        },
    };
}

/**
 * Single-project workspace whose task prints a marker to stdout via `node`,
 * which passes arguments through verbatim on every platform (unlike `echo`,
 * whose availability and quote-handling vary across shells).
 */
function loggingTaskSpec(): WorkspaceSpec {
    return {
        workspace: { projects: ["**"] },
        projects: {
            app: {
                name: "app",
                tasks: { build: { exec: `node -e "console.log('OUT-MARK')"` } },
            },
        },
    };
}

/**
 * Single-project workspace whose task prints a marker and then exits non-zero.
 * Used to exercise the `failed` log-capture policy, which surfaces output only
 * when a task fails. `node -e` guarantees the marker is emitted and the
 * non-zero exit is observed on every platform.
 */
function failingTaskSpec(): WorkspaceSpec {
    return {
        workspace: { projects: ["**"] },
        projects: {
            app: {
                name: "app",
                tasks: {
                    build: {
                        exec: `node -e "console.log('FAIL-MARK'); process.exit(1)"`,
                    },
                },
            },
        },
    };
}

/**
 * Single-project workspace whose task increments a nonce file and prints its
 * value (`RUN-MARK-<n>`). The nonce lives in the workspace root (`../nonce.txt`
 * relative to the task's project-dir cwd), so it is outside the project's
 * hashed input tree and never invalidates the task's cache key.
 *
 * On a cache hit the command is not re-executed, so the replayed output pins
 * the first run's value (`RUN-MARK-1`); a fresh re-execution would print
 * `RUN-MARK-2`. This lets the cached-logs tests distinguish a genuine
 * cache-hit replay from a fresh run purely from the surfaced logs.
 */
function cachedLoggingTaskSpec(): WorkspaceSpec {
    return {
        workspace: { projects: ["**"] },
        projects: {
            app: {
                name: "app",
                tasks: {
                    build: {
                        exec: `node -e "const fs=require('fs');const p='../nonce.txt';let n=0;try{n=Number(fs.readFileSync(p,'utf8'))||0}catch(e){}n++;fs.writeFileSync(p,String(n));console.log('RUN-MARK-'+n)"`,
                    },
                },
            },
        },
    };
}

/**
 * Like `cachedLoggingTaskSpec`, but the task fails (exit 1) on its first run
 * and succeeds from the second run on, printing `RUN-MARK-<n>` each time. A
 * cache replay of the first run is therefore a failure, while a re-execution
 * succeeds with a higher marker.
 */
function failsOnceTaskSpec(): WorkspaceSpec {
    return {
        workspace: { projects: ["**"] },
        projects: {
            app: {
                name: "app",
                tasks: {
                    build: {
                        exec: `node -e "const fs=require('fs');const p='../nonce.txt';let n=0;try{n=Number(fs.readFileSync(p,'utf8'))||0}catch(e){}n++;fs.writeFileSync(p,String(n));console.log('RUN-MARK-'+n);process.exit(n===1?1:0)"`,
                    },
                },
            },
        },
    };
}

/**
 * A workspace whose generator has a conditional input gated on the value of a
 * preceding input. `version` is a `string-array` (multi-select) defaulting to `["custom"]`, and
 * `crate_version` is only active when `version == 'custom'`.
 *
 * This mirrors the real `crate` generator and exercises default-value
 * propagation during validation: the `if` expression references
 * `inputs.version`, which is only present if the resolved default of `version`
 * is threaded into the condition context. Without that propagation the Tera
 * render of `{{ inputs.version == 'custom' }}` fails and validation reports a
 * `_configuration` error instead of evaluating the input tree.
 */
function conditionalGeneratorSpec(): WorkspaceSpec {
    return {
        workspace: {
            projects: ["**"],
            generators: [{ source: "local", path: "generators/**" }],
        },
        projects: {
            "generators/conditional/generator.omni.yaml": {
                name: "conditional",
                description: "conditional input gated on another input's value",
                inputs: [
                    {
                        type: "string-array",
                        name: "version",
                        message: "Version",
                        default: ["custom"],
                        allowed: [
                            {
                                name: "Inherit from workspace",
                                value: "workspace",
                            },
                            { name: "Custom", value: "custom" },
                        ],
                    },
                    {
                        if: "{{ inputs.version == 'custom' }}",
                        type: "string",
                        name: "crate_version",
                        message: "Crate version",
                        default: "0.0.0",
                    },
                ],
                actions: [
                    {
                        type: "add-content",
                        output_path: "version.txt",
                        content: "{{ inputs.version }}",
                    },
                ],
            },
        },
        files: { ".omni/sources/generator/.keep": "" },
    };
}

/**
 * Like {@link conditionalGeneratorSpec} but the conditional input has no
 * default, so it is *required* whenever its `if` condition is active. This lets
 * tests observe whether the condition evaluated truthy (input required) or
 * falsy (input skipped) purely from the validation result.
 */
function conditionalRequiredGeneratorSpec(): WorkspaceSpec {
    return {
        workspace: {
            projects: ["**"],
            generators: [{ source: "local", path: "generators/**" }],
        },
        projects: {
            "generators/conditional/generator.omni.yaml": {
                name: "conditional",
                description:
                    "required conditional input gated on another input",
                inputs: [
                    {
                        type: "string-array",
                        name: "version",
                        message: "Version",
                        default: ["custom"],
                        allowed: [
                            {
                                name: "Inherit from workspace",
                                value: "workspace",
                            },
                            { name: "Custom", value: "custom" },
                        ],
                    },
                    {
                        if: "{{ inputs.version == 'custom' }}",
                        type: "string",
                        name: "crate_version",
                        message: "Crate version",
                    },
                ],
                actions: [
                    {
                        type: "add-content",
                        output_path: "version.txt",
                        content: "{{ inputs.version }}",
                    },
                ],
            },
        },
        files: { ".omni/sources/generator/.keep": "" },
    };
}

// ---------------------------------------------------------------------------
// Protocol — tools/list
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (protocol)",
    {
        tags: ["mcp"],
    },
    () => {
        it("tools/list returns all 29 expected tools", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const { tools } = await client.listTools();

            const names = tools.map((t) => t.name).sort();
            expect(names).toEqual(
                [
                    "cache_eligibility",
                    "cache_prune",
                    "cache_stats",
                    "exec_command",
                    "code_explain",
                    "code_list",
                    "generator_inspect",
                    "generator_list",
                    "generator_run",
                    "generator_validate_input",
                    "hash_project",
                    "hash_workspace",
                    "ignore_clean",
                    "ignore_sync",
                    "migrate_plan",
                    "plugin_inspect",
                    "plugin_list",
                    "project_config",
                    "project_list",
                    "projection_prune",
                    "projection_status",
                    "projection_sync",
                    "projection_unlink",
                    "remote_sources_install",
                    "task_run",
                    "tool_inspect",
                    "tool_list",
                    "tool_run",
                    "workspace_info",
                ].sort(),
            );
        });

        it("read-only tools carry readOnlyHint: true", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const { tools } = await client.listTools();
            const byName = Object.fromEntries(tools.map((t) => [t.name, t]));

            const readOnlyTools = [
                "workspace_info",
                "project_list",
                "project_config",
                "plugin_list",
                "plugin_inspect",
                "migrate_plan",
                "generator_list",
                "generator_inspect",
                "generator_validate_input",
                "hash_workspace",
                "hash_project",
                "cache_stats",
                "cache_eligibility",
                "tool_list",
                "tool_inspect",
                "projection_status",
                "code_explain",
                "code_list",
            ];
            for (const name of readOnlyTools) {
                expect(
                    byName[name]?.annotations?.readOnlyHint,
                    `${name} should be read-only`,
                ).toBe(true);
            }
        });

        it("write tools do not have readOnlyHint set", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const { tools } = await client.listTools();
            const byName = Object.fromEntries(tools.map((t) => [t.name, t]));

            const writeTools = [
                "generator_run",
                "cache_prune",
                "task_run",
                "exec_command",
                "tool_run",
                "projection_sync",
                "projection_unlink",
                "projection_prune",
            ];
            for (const name of writeTools) {
                expect(
                    byName[name]?.annotations?.readOnlyHint,
                    `${name} should not be read-only`,
                ).not.toBe(true);
            }
        });
    },
);

// ---------------------------------------------------------------------------
// workspace_info
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (workspace_info)",
    {
        tags: ["mcp"],
    },
    () => {
        it("returns root_dir matching the workspace directory", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({ name: "workspace_info" });
            const data = getContent<{ root_dir: string; cache_dir: string }>(
                result,
            );

            expect(cleanPath(data.root_dir)).toBe(cleanPath(ws.cwd));
        });

        it("cache_dir is nested inside root_dir", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({ name: "workspace_info" });
            const data = getContent<{ root_dir: string; cache_dir: string }>(
                result,
            );

            expect(normalize(data.cache_dir)).toContain(
                normalize(data.root_dir),
            );
        });

        it("env_vars is a string-to-string map", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({ name: "workspace_info" });
            const data = getContent<{
                env_vars: Record<string, unknown>;
            }>(result);

            expect(typeof data.env_vars).toBe("object");
            for (const value of Object.values(data.env_vars)) {
                expect(typeof value).toBe("string");
            }
        });
    },
);

// ---------------------------------------------------------------------------
// project_list
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (project_list)",
    {
        tags: ["mcp"],
    },
    () => {
        it("lists every project in the workspace", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({ name: "project_list" });
            const data = getContent<{ projects: string[] }>(result);

            expect(data.projects).toContain("app");
        });

        it("lists all projects in a multi-project workspace", async () => {
            const ws = makeWorkspace(twoProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({ name: "project_list" });
            const data = getContent<{ projects: string[] }>(result);

            expect(data.projects).toContain("alpha");
            expect(data.projects).toContain("beta");
            expect(data.projects).toHaveLength(2);
        });

        // The server is long-lived, so workspace config edits made while it
        // runs must be picked up without reconnecting.
        it("picks up project globs added to the workspace config while running", async () => {
            const ws = makeWorkspace(splitLayoutSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const before = getContent<{ projects: string[] }>(
                await client.callTool({ name: "project_list" }),
            );
            expect(before.projects).toEqual(["alpha"]);

            ws.write("workspace.omni.yaml", {
                projects: ["apps/**", "libs/**"],
            });

            const after = getContent<{ projects: string[] }>(
                await client.callTool({ name: "project_list" }),
            );
            expect(after.projects).toHaveLength(2);
            expect(after.projects).toContain("alpha");
            expect(after.projects).toContain("beta");
        });

        it("reports an invalid workspace config edit and recovers once fixed", async () => {
            const ws = makeWorkspace(splitLayoutSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            await client.callTool({ name: "project_list" });

            ws.write("workspace.omni.yaml", "projects: [apps/**\n");

            await expect(
                client.callTool({ name: "project_list" }),
            ).rejects.toThrow(/workspace configuration/);

            ws.write("workspace.omni.yaml", {
                projects: ["apps/**", "libs/**"],
            });

            const recovered = getContent<{ projects: string[] }>(
                await client.callTool({ name: "project_list" }),
            );
            expect(recovered.projects).toHaveLength(2);
            expect(recovered.projects).toContain("beta");
        });

        it("lists only runnable projects by default, with entries", async () => {
            const ws = makeWorkspace(mixedProjectConfigsSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const data = getContent<{
                projects: string[];
                entries: ProjectListEntry[];
            }>(await client.callTool({ name: "project_list" }));

            expect(data.projects).toEqual(["app", "lib"]);
            expect(data.entries).toEqual([
                {
                    name: "app",
                    path: "apps/app/project.omni.yaml",
                    base: false,
                    discovered: true,
                },
                {
                    name: "lib",
                    path: "apps/lib/project.omni.yaml",
                    base: false,
                    discovered: true,
                },
            ]);
        });

        it("honors the visibility params", async () => {
            const ws = makeWorkspace(mixedProjectConfigsSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const names = async (args: Record<string, boolean>) =>
                getContent<{ projects: string[] }>(
                    await client.callTool({
                        name: "project_list",
                        arguments: args,
                    }),
                ).projects;

            expect(await names({ include_base: true })).toEqual([
                "app",
                "lib",
                "shared-base",
                "tpl",
            ]);
            expect(await names({ include_extended: true })).toEqual([
                "app",
                "lib",
                "shared-base",
            ]);
            expect(await names({ all: true })).toEqual([
                "app",
                "lib",
                "shared-base",
                "tpl",
            ]);
        });
    },
);

// ---------------------------------------------------------------------------
// project_config
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (project_config)",
    {
        tags: ["mcp"],
    },
    () => {
        it("returns config and tasks for a known project", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "project_config",
                arguments: { name: "app" },
            });
            const data = getContent<{
                name: string;
                dir: string;
                tasks: Array<{ name: string }>;
            }>(result);

            expect(data.name).toBe("app");
            expect(data.dir).toBeTruthy();
            const taskNames = data.tasks.map((t) => t.name);
            expect(taskNames).toContain("build");
            expect(taskNames).toContain("test");
        });

        it("rejects an unknown project with a protocol error", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            await expect(
                client.callTool({
                    name: "project_config",
                    arguments: { name: "does-not-exist" },
                }),
            ).rejects.toThrow(Error);
        });

        it("selects a config by an entry path from project_list", async () => {
            const ws = makeWorkspace(mixedProjectConfigsSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const { entries } = getContent<{ entries: ProjectListEntry[] }>(
                await client.callTool({
                    name: "project_list",
                    arguments: { all: true },
                }),
            );
            const shared = entries.find((e) => e.name === "shared-base");
            expect(shared).toBeDefined();

            const data = getContent<{ name: string; warnings: string[] }>(
                await client.callTool({
                    name: "project_config",
                    arguments: { path: shared?.path },
                }),
            );

            expect(data.name).toBe("shared-base");
            expect(data.warnings).toEqual([]);
        });

        it("rejects both or neither of name and path as invalid params", async () => {
            const ws = makeWorkspace(mixedProjectConfigsSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            for (const args of [
                {},
                { name: "app", path: "apps/app/project.omni.yaml" },
            ]) {
                await expect(
                    client.callTool({
                        name: "project_config",
                        arguments: args,
                    }),
                ).rejects.toThrow(/exactly one of `name` or `path`/);
            }
        });
    },
);

// ---------------------------------------------------------------------------
// generator_list
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (generator_list)",
    {
        tags: ["mcp", "generator"],
    },
    () => {
        it("lists generators declared in the workspace", async () => {
            const ws = makeWorkspace(scaffoldGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({ name: "generator_list" });
            const data = getContent<{
                generators: Array<{ name: string; description?: string }>;
            }>(result);

            const scaffold = data.generators.find((g) => g.name === "scaffold");
            expect(scaffold).toBeDefined();
            expect(scaffold?.description).toBe("scaffolds a greeting file");
        });

        it("returns an empty list when no generators are configured", async () => {
            // Strip the generators source from the scaffold spec but keep the
            // seeded `.omni/sources/generator/` directory — without it the
            // generator lock-file path doesn't exist and omni errors on Windows.
            const base = scaffoldGeneratorSpec();
            const ws = makeWorkspace({
                ...base,
                workspace: { projects: ["**"] },
            });
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({ name: "generator_list" });
            const data = getContent<{ generators: unknown[] }>(result);

            expect(data.generators).toHaveLength(0);
        });

        it("omits generators with `user_invocable: false`", async () => {
            // A non-user-invocable generator is only callable by other generators,
            // so `generator_list` must not expose it to MCP clients.
            const spec = scaffoldGeneratorSpec();
            if (spec.projects) {
                spec.projects["generators/internal/generator.omni.yaml"] = {
                    name: "internal-helper",
                    description: "only callable by other generators",
                    user_invocable: false,
                    actions: [],
                };
            }
            const ws = makeWorkspace(spec);
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({ name: "generator_list" });
            const data = getContent<{
                generators: Array<{ name: string; description?: string }>;
            }>(result);

            const names = data.generators.map((g) => g.name);
            // The user-invocable generator is exposed...
            expect(names).toContain("scaffold");
            // ...while the non-user-invocable one is filtered out.
            expect(names).not.toContain("internal-helper");
        });
    },
);

// ---------------------------------------------------------------------------
// generator_inspect
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (generator_inspect)",
    {
        tags: ["mcp", "generator"],
    },
    () => {
        it("returns the input schema and targets for a generator", async () => {
            const ws = makeWorkspace(scaffoldGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "generator_inspect",
                arguments: { name: "scaffold" },
            });
            const data = getContent<{
                name: string;
                description?: string;
                inputs: Array<{
                    name: string;
                    kind: string;
                    required: boolean;
                    default?: unknown;
                    remember: boolean;
                }>;
                targets: Array<{ key: string; default_path: string }>;
            }>(result);

            expect(data.name).toBe("scaffold");
            expect(data.description).toBe("scaffolds a greeting file");

            const subject = data.inputs.find((i) => i.name === "subject");
            expect(subject).toBeDefined();
            expect(subject?.kind).toBe("string");
            // Has a static default "world" so it is not required.
            expect(subject?.required).toBe(false);
            expect(subject?.default).toBe("world");
            // Declared with remember: true in the fixture.

            expect(data.targets.find((t) => t.key === "dest")).toBeDefined();
        });

        it("rejects an unknown generator with a protocol error", async () => {
            const ws = makeWorkspace(scaffoldGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            await expect(
                client.callTool({
                    name: "generator_inspect",
                    arguments: { name: "no-such-generator" },
                }),
            ).rejects.toThrow(Error);
        });
    },
);

// ---------------------------------------------------------------------------
// generator_run
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (generator_run)",
    {
        tags: ["mcp", "generator"],
    },
    () => {
        it("dry_run=true reports actions without writing files", async () => {
            const ws = makeWorkspace(scaffoldGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "generator_run",
                arguments: {
                    name: "scaffold",
                    output_dir: ws.path("out"),
                    dry_run: true,
                    use_defaults: true,
                },
            });
            const data = getContent<{ ok: boolean; actions: unknown[] }>(
                result,
            );

            expect(data.ok).toBe(true);
            expect(data.actions.length).toBeGreaterThan(0);
            // File must NOT exist when dry_run is true.
            expect(ws.exists("out/src/greeting.txt")).toBe(false);
        });

        it("scaffolds files with use_defaults=true", async () => {
            const ws = makeWorkspace(scaffoldGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "generator_run",
                arguments: {
                    name: "scaffold",
                    output_dir: ws.path("out"),
                    dry_run: false,
                    use_defaults: true,
                    save_session: false,
                    ignore_session: true,
                },
            });
            const data = getContent<{ ok: boolean }>(result);

            expect(data.ok).toBe(true);
            expect(ws.exists("out/src/greeting.txt")).toBe(true);
            expect(ws.read("out/src/greeting.txt")).toContain("Hello world!");
        });

        it("input_values override defaults in the generated output", async () => {
            const ws = makeWorkspace(scaffoldGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            await client.callTool({
                name: "generator_run",
                arguments: {
                    name: "scaffold",
                    output_dir: ws.path("custom"),
                    dry_run: false,
                    use_defaults: false,
                    save_session: false,
                    ignore_session: true,
                    input_values: { subject: "MCP" },
                },
            });

            expect(ws.read("custom/src/greeting.txt")).toContain("Hello MCP!");
        });
    },
);

// ---------------------------------------------------------------------------
// generator_run — parallel / concurrency
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (generator_run parallelism)",
    {
        tags: ["mcp", "generator"],
    },
    () => {
        it("concurrent runs to different output dirs all complete without errors", async () => {
            // Fire N runs simultaneously against separate output dirs. The workspace
            // lock serializes them internally, but since the outputs are disjoint
            // every run should succeed and write the correct file.
            const ws = makeWorkspace(scaffoldGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const N = 5;
            const results = await Promise.all(
                Array.from({ length: N }, (_, i) =>
                    client.callTool({
                        name: "generator_run",
                        arguments: {
                            name: "scaffold",
                            output_dir: ws.path(`out-${i}`),
                            dry_run: false,
                            use_defaults: false,
                            save_session: false,
                            ignore_session: true,
                            input_values: { subject: `Run${i}` },
                        },
                    }),
                ),
            );

            results.forEach((result, i) => {
                const data = getContent<{ ok: boolean }>(result);
                expect(data.ok).toBe(true);
                expect(ws.exists(`out-${i}/src/greeting.txt`)).toBe(true);
                expect(ws.read(`out-${i}/src/greeting.txt`)).toContain(
                    `Hello Run${i}!`,
                );
            });
        });

        it("concurrent runs modifying a shared workspace-level file preserve all changes", async () => {
            // This directly exercises the read-modify-write race that prompted the
            // workspace lock. The `append-content` action reads `registry.txt`,
            // inserts a line after the sentinel, and writes it back. Without
            // serialization the second concurrent run would read the original file
            // and overwrite the first run's entry. With the lock both entries survive.
            const ws = makeWorkspace(appendGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            await Promise.all([
                client.callTool({
                    name: "generator_run",
                    arguments: {
                        name: "appender",
                        output_dir: ws.path("out"),
                        dry_run: false,
                        use_defaults: false,
                        save_session: false,
                        ignore_session: true,
                        input_values: { entry: "alpha" },
                    },
                }),
                client.callTool({
                    name: "generator_run",
                    arguments: {
                        name: "appender",
                        output_dir: ws.path("out"),
                        dry_run: false,
                        use_defaults: false,
                        save_session: false,
                        ignore_session: true,
                        input_values: { entry: "beta" },
                    },
                }),
            ]);

            // Both entries must appear — a race would cause one to be silently lost.
            const registry = ws.read("registry.txt");
            expect(registry).toContain("alpha");
            expect(registry).toContain("beta");
        });
    },
);

// ---------------------------------------------------------------------------
// generator_run — recursion detection
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (generator_run recursion)",
    {
        tags: ["mcp", "generator"],
    },
    () => {
        it("rejects a generator that directly invokes itself", async () => {
            // loop → loop. detect_recursion runs before any action executes, so the
            // call must reject rather than recurse until exhaustion.
            const ws = makeWorkspace(selfRecursiveGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            await expect(
                client.callTool({
                    name: "generator_run",
                    arguments: {
                        name: "loop",
                        output_dir: ws.path("out"),
                        dry_run: false,
                        use_defaults: true,
                        save_session: false,
                        ignore_session: true,
                    },
                }),
            ).rejects.toThrow(Error);

            // Nothing should have been written.
            expect(ws.exists("out")).toBe(false);
        });

        it("rejects a generator caught in an indirect (mutual) recursion cycle", async () => {
            // ping → pong → ping.
            const ws = makeWorkspace(mutualRecursionGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            await expect(
                client.callTool({
                    name: "generator_run",
                    arguments: {
                        name: "ping",
                        output_dir: ws.path("out"),
                        dry_run: false,
                        use_defaults: true,
                        save_session: false,
                        ignore_session: true,
                    },
                }),
            ).rejects.toThrow(Error);
        });

        it("rejects recursion even on a dry run", async () => {
            // The recursion guard precedes the dry-run/commit split, so a dry run is
            // rejected just like a real run.
            const ws = makeWorkspace(selfRecursiveGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            await expect(
                client.callTool({
                    name: "generator_run",
                    arguments: {
                        name: "loop",
                        output_dir: ws.path("out"),
                        dry_run: true,
                        use_defaults: true,
                        save_session: false,
                        ignore_session: true,
                    },
                }),
            ).rejects.toThrow(Error);
        });

        it("runs a valid non-cyclic run-generator chain to completion", async () => {
            // parent → child (no cycle). Proves detect_recursion does not
            // false-positive on legitimate composition and that the nested
            // generator actually executes and writes its file.
            const ws = makeWorkspace(nestedGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "generator_run",
                arguments: {
                    name: "parent",
                    output_dir: ws.path("out"),
                    dry_run: false,
                    use_defaults: true,
                    save_session: false,
                    ignore_session: true,
                },
            });
            const data = getContent<{ ok: boolean }>(result);

            expect(data.ok).toBe(true);
            expect(ws.exists("out/nested.txt")).toBe(true);
            expect(ws.read("out/nested.txt")).toContain("from child");
        });
    },
);

// ---------------------------------------------------------------------------
// generator_run — max_depth (configurable nesting limit)
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (generator_run max_depth)",
    {
        tags: ["mcp", "generator"],
    },
    () => {
        it("aborts a legitimate (acyclic) chain when max_depth is set below its nesting", async () => {
            // parent → child is a valid, non-cyclic chain: child runs at depth 1.
            // With max_depth=0 the nested run exceeds the cap and is rejected even
            // though there is no recursion. Proves the depth cap is not
            // recursion-specific and is honored downward.
            const ws = makeWorkspace(nestedGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            await expect(
                client.callTool({
                    name: "generator_run",
                    arguments: {
                        name: "parent",
                        output_dir: ws.path("out"),
                        dry_run: false,
                        use_defaults: true,
                        save_session: false,
                        ignore_session: true,
                        max_depth: 0,
                    },
                }),
            ).rejects.toThrow(Error);

            // The nested write must not have happened.
            expect(ws.exists("out/nested.txt")).toBe(false);
        });

        it("runs the same chain when max_depth is raised to allow the nesting", async () => {
            // Same fixture, but an explicit, generous max_depth lets the depth-1
            // nested generator run. Proves the cap is configurable upward.
            const ws = makeWorkspace(nestedGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "generator_run",
                arguments: {
                    name: "parent",
                    output_dir: ws.path("out"),
                    dry_run: false,
                    use_defaults: true,
                    save_session: false,
                    ignore_session: true,
                    max_depth: 5,
                },
            });
            const data = getContent<{ ok: boolean }>(result);

            expect(data.ok).toBe(true);
            expect(ws.read("out/nested.txt")).toContain("from child");
        });
    },
);

// ---------------------------------------------------------------------------
// generator_validate_input
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (generator_validate_input)",
    {
        tags: ["mcp", "generator", "input"],
    },
    () => {
        it("keeps secret values out of validator results", async () => {
            const secret = "validator-secret-sentinel";
            const ws = makeWorkspace({
                workspace: {
                    projects: ["**"],
                    generators: [{ source: "local", path: "generators/**" }],
                },
                projects: {
                    "generators/secret/generator.omni.yaml": {
                        name: "secret",
                        display_name: "Secret",
                        description: "Secret validator fixture",
                        inputs: [
                            {
                                type: "string",
                                name: "token",
                                message: "Token",
                                secret: true,
                                validators: [
                                    {
                                        condition: false,
                                        error_message: "{{ value }} is invalid",
                                    },
                                ],
                            },
                        ],
                        actions: [],
                    },
                },
                files: { ".omni/sources/generator/.keep": "" },
            });
            const { client } = await connectMcp({ cwd: ws.cwd });
            const result = await client.callTool({
                name: "generator_validate_input",
                arguments: {
                    name: "secret",
                    input_values: { token: secret },
                    use_defaults: false,
                },
            });
            const data = getContent<{
                valid: boolean;
                errors: Array<{ input_name: string; message: string }>;
            }>(result);

            expect(data.valid).toBe(false);
            expect(data.errors).toEqual([
                {
                    input_name: "token",
                    message: expect.stringContaining(
                        "value does not pass validation",
                    ),
                },
            ]);
            expect(JSON.stringify(result)).not.toContain(secret);
        });

        it("valid=true when an explicit value is provided for the required input", async () => {
            const ws = makeWorkspace(scaffoldGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "generator_validate_input",
                arguments: {
                    name: "scaffold",
                    input_values: { subject: "Alice" },
                    use_defaults: false,
                },
            });
            const data = getContent<{ valid: boolean; errors: unknown[] }>(
                result,
            );

            expect(data.valid).toBe(true);
            expect(data.errors).toHaveLength(0);
        });

        it("valid=true when use_defaults=true fills inputs without explicit values", async () => {
            const ws = makeWorkspace(scaffoldGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "generator_validate_input",
                arguments: {
                    name: "scaffold",
                    input_values: {},
                    use_defaults: true,
                },
            });
            const data = getContent<{ valid: boolean }>(result);

            expect(data.valid).toBe(true);
        });

        it("valid=true with use_defaults=true when a conditional input is gated on another input's default", async () => {
            // Regression: the `crate_version` input's `if` references
            // `inputs.version`, which is only resolved via `version`'s default.
            // Before default-value propagation in validation, rendering
            // `{{ inputs.version == 'custom' }}` failed and surfaced as a
            // `_configuration` error rather than a clean valid result.
            const ws = makeWorkspace(conditionalGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "generator_validate_input",
                arguments: {
                    name: "conditional",
                    input_values: {},
                    use_defaults: true,
                },
            });
            const data = getContent<{
                valid: boolean;
                errors: Array<{ input_name: string; message: string }>;
            }>(result);

            expect(data.valid).toBe(true);
            expect(data.errors).toHaveLength(0);
        });

        it("evaluates a conditional input's gate against an explicitly provided parent value", async () => {
            // version=workspace makes the `{{ inputs.version == 'custom' }}` gate
            // false, so `crate_version` is skipped entirely and is not required —
            // even with use_defaults=false.
            const ws = makeWorkspace(conditionalRequiredGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "generator_validate_input",
                arguments: {
                    name: "conditional",
                    input_values: { version: "workspace" },
                    use_defaults: false,
                },
            });
            const data = getContent<{ valid: boolean; errors: unknown[] }>(
                result,
            );

            expect(data.valid).toBe(true);
            expect(data.errors).toHaveLength(0);
        });

        it("flags a required conditional input as missing when its gate is active", async () => {
            // version=custom activates the gate, so the required `crate_version`
            // (no default) must be reported missing rather than silently passing or
            // erroring on condition rendering.
            const ws = makeWorkspace(conditionalRequiredGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "generator_validate_input",
                arguments: {
                    name: "conditional",
                    input_values: { version: "custom" },
                    use_defaults: false,
                },
            });
            const data = getContent<{
                valid: boolean;
                errors: Array<{ input_name: string; message: string }>;
            }>(result);

            expect(data.valid).toBe(false);
            expect(
                data.errors.some((e) => e.input_name === "crate_version"),
            ).toBe(true);
            // Must be a per-field error, not a config-level rendering failure.
            expect(
                data.errors.some((e) => e.input_name === "_configuration"),
            ).toBe(false);
        });

        it("required conditional input passes when its gate is active via the parent default", async () => {
            // No version provided → version resolves to its default "custom" →
            // gate active → crate_version is required and is satisfied here by an
            // explicit value, proving the default propagates into the gate.
            const ws = makeWorkspace(conditionalRequiredGeneratorSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "generator_validate_input",
                arguments: {
                    name: "conditional",
                    input_values: { crate_version: "1.2.3" },
                    use_defaults: true,
                },
            });
            const data = getContent<{ valid: boolean; errors: unknown[] }>(
                result,
            );

            expect(data.valid).toBe(true);
            expect(data.errors).toHaveLength(0);
        });
    },
);

// ---------------------------------------------------------------------------
// hash_workspace
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (hash_workspace)",
    {
        tags: ["mcp", "hashing"],
    },
    () => {
        it("returns a non-empty hash string", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({ name: "hash_workspace" });
            const data = getContent<{ hash: string }>(result);

            expect(typeof data.hash).toBe("string");
            expect(data.hash.length).toBeGreaterThan(0);
        });

        it("hash changes after a project config is modified", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const first = await client.callTool({ name: "hash_workspace" });
            const h1 = getContent<{ hash: string }>(first).hash;

            ws.write("app/project.omni.yaml", {
                name: "app",
                tasks: {
                    build: { exec: 'echo "modified build"' },
                    test: { exec: 'echo "test app"' },
                },
            });

            const second = await client.callTool({ name: "hash_workspace" });
            const h2 = getContent<{ hash: string }>(second).hash;

            expect(h1).not.toBe(h2);
        });
    },
);

// ---------------------------------------------------------------------------
// hash_project
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (hash_project)",
    {
        tags: ["mcp", "hashing"],
    },
    () => {
        it("returns a hash for a named project", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "hash_project",
                arguments: { name: "app" },
            });
            const data = getContent<{ hash: string }>(result);

            expect(typeof data.hash).toBe("string");
            expect(data.hash.length).toBeGreaterThan(0);
        });

        it("project hash differs from workspace hash in a multi-project workspace", async () => {
            const ws = makeWorkspace(twoProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const wsResult = await client.callTool({ name: "hash_workspace" });
            const projResult = await client.callTool({
                name: "hash_project",
                arguments: { name: "alpha" },
            });

            const wsHash = getContent<{ hash: string }>(wsResult).hash;
            const projHash = getContent<{ hash: string }>(projResult).hash;

            expect(wsHash).not.toBe(projHash);
        });

        it("rejects an unknown project with a protocol error", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            await expect(
                client.callTool({
                    name: "hash_project",
                    arguments: { name: "does-not-exist" },
                }),
            ).rejects.toThrow(Error);
        });
    },
);

// ---------------------------------------------------------------------------
// cache_eligibility
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (cache_eligibility)",
    {
        tags: ["mcp", "caching"],
    },
    () => {
        const spec = (): WorkspaceSpec => ({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        gen: { exec: 'echo "gen"', cache: { enabled: false } },
                        build: {
                            exec: 'echo "build"',
                            dependencies: ["gen"],
                            cache: { enabled: true },
                        },
                    },
                },
            },
        });

        it("lists statuses and the explicit contradiction without running tasks", async () => {
            const ws = makeWorkspace(spec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "cache_eligibility",
                arguments: { tasks: ["build"] },
            });
            const data = getContent<{
                tasks: Array<{ task: string; status: string }>;
                contradictions: Array<{
                    dependent: string;
                    dependency: string;
                }>;
            }>(result);

            expect(data.tasks.find((t) => t.task === "app#build")?.status).toBe(
                "demoted",
            );
            expect(data.tasks.find((t) => t.task === "app#gen")?.status).toBe(
                "disabled",
            );
            expect(data.contradictions).toHaveLength(1);
            expect(data.contradictions[0]?.dependent).toBe("app#build");
            expect(data.contradictions[0]?.dependency).toBe("app#gen");
        });

        it("requires a task selection", async () => {
            const ws = makeWorkspace(spec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            await expect(
                client.callTool({
                    name: "cache_eligibility",
                    arguments: {},
                }),
            ).rejects.toThrow(/at least one task/);
        });
    },
);

// ---------------------------------------------------------------------------
// cache_stats
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (cache_stats)",
    {
        tags: ["mcp", "caching"],
    },
    () => {
        it("returns an empty project list for a fresh workspace", async () => {
            // Seed .omni/cache/ so the cache directory chain exists on Windows;
            // without it omni errors when trying to read from a non-existent path.
            const ws = makeWorkspace({
                ...singleProjectSpec(),
                files: { ".omni/cache/.keep": "" },
            });
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "cache_stats",
                arguments: {},
            });
            const data = getContent<{ projects: unknown[] }>(result);

            expect(data.projects).toHaveLength(0);
        });

        it("reflects entries after tasks have been run", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const seed = await runOmni(["run", "build"], { cwd: ws.cwd });
            expect(seed).toHaveSucceeded();

            const { client } = await connectMcp({ cwd: ws.cwd });
            const result = await client.callTool({
                name: "cache_stats",
                arguments: {},
            });
            const data = getContent<{
                projects: Array<{
                    project_name: string;
                    tasks: Array<{ task_name: string }>;
                }>;
            }>(result);

            const appProject = data.projects.find(
                (p) => p.project_name === "app",
            );
            expect(appProject).toBeDefined();
            expect(
                appProject?.tasks.find((t) => t.task_name === "build"),
            ).toBeDefined();
        });

        it("project filter narrows results to matching projects", async () => {
            const ws = makeWorkspace(twoProjectSpec());
            const seed = await runOmni(["run", "build"], { cwd: ws.cwd });
            expect(seed).toHaveSucceeded();

            const { client } = await connectMcp({ cwd: ws.cwd });
            const result = await client.callTool({
                name: "cache_stats",
                arguments: { project: ["alpha"] },
            });
            const data = getContent<{
                projects: Array<{ project_name: string }>;
            }>(result);

            expect(data.projects.every((p) => p.project_name === "alpha")).toBe(
                true,
            );
        });
    },
);

// ---------------------------------------------------------------------------
// cache_prune
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (cache_prune)",
    {
        tags: ["mcp", "caching"],
    },
    () => {
        it("rejects combining orphan and stale", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });
            await expect(
                client.callTool({
                    name: "cache_prune",
                    arguments: { orphan: true, stale: true },
                }),
            ).rejects.toThrow(/orphan pruning cannot be combined with stale/);
        });

        it("still accepts the retired stale_only argument name", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });
            await expect(
                client.callTool({
                    name: "cache_prune",
                    arguments: { orphan: true, stale_only: true },
                }),
            ).rejects.toThrow(/orphan pruning cannot be combined with stale/);
        });

        it("dry_run=true (default) reports entries without removing them", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const seed = await runOmni(["run", "build"], { cwd: ws.cwd });
            expect(seed).toHaveSucceeded();

            const { client } = await connectMcp({ cwd: ws.cwd });
            const pruneResult = await client.callTool({
                name: "cache_prune",
                arguments: { dry_run: true },
            });
            const pruneData = getContent<{
                dry_run: boolean;
                entries_pruned: number;
            }>(pruneResult);

            expect(pruneData.dry_run).toBe(true);

            // Cache must still be intact after a dry run.
            const statsResult = await client.callTool({
                name: "cache_stats",
                arguments: {},
            });
            const statsData = getContent<{ projects: unknown[] }>(statsResult);
            expect(statsData.projects.length).toBeGreaterThan(0);
        });

        it("dry_run=false reports that entries were pruned", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const seed = await runOmni(["run", "build"], { cwd: ws.cwd });
            expect(seed).toHaveSucceeded();

            const { client } = await connectMcp({ cwd: ws.cwd });
            const pruneResult = await client.callTool({
                name: "cache_prune",
                arguments: { dry_run: false },
            });
            const pruneData = getContent<{
                dry_run: boolean;
                entries_pruned: number;
                bytes_freed: number;
            }>(pruneResult);

            expect(pruneData.dry_run).toBe(false);
            expect(pruneData.entries_pruned).toBeGreaterThan(0);
            expect(typeof pruneData.bytes_freed).toBe("number");
        });
    },
);

// ---------------------------------------------------------------------------
// task_run
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (task_run)",
    {
        tags: ["mcp", "execution"],
    },
    () => {
        it("runs a named task and reports completed status with exit code 0", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "task_run",
                arguments: { tasks: ["build"] },
            });
            const data = getContent<{
                ok: boolean;
                results: Array<{
                    project: string;
                    task: string;
                    status: string;
                    exit_code?: number;
                }>;
            }>(result);

            expect(data.ok).toBe(true);
            const buildResult = data.results.find((r) => r.task === "build");
            expect(buildResult).toBeDefined();
            expect(buildResult?.status).toBe("completed");
            expect(buildResult?.exit_code).toBe(0);
        });

        it("project filter limits execution to matching projects", async () => {
            const ws = makeWorkspace(twoProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "task_run",
                arguments: { tasks: ["build"], project: ["alpha"] },
            });
            const data = getContent<{
                ok: boolean;
                results: Array<{ project: string }>;
            }>(result);

            expect(data.ok).toBe(true);
            expect(data.results.every((r) => r.project === "alpha")).toBe(true);
        });
    },
);

// ---------------------------------------------------------------------------
// exec_command
// ---------------------------------------------------------------------------

describe(
    "+mcp @mcp @cli (exec_command)",
    {
        tags: ["mcp"],
    },
    () => {
        it("runs a command across all workspace projects and returns results", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "exec_command",
                arguments: { cmd: ["echo", "hello"] },
            });
            const data = getContent<{
                ok: boolean;
                results: Array<{ project: string; status: string }>;
            }>(result);

            // The result must be a valid object with the expected shape; `ok` may
            // be false on platforms where `echo` is a shell builtin rather than a
            // standalone binary.
            expect(typeof data.ok).toBe("boolean");
            expect(data.results.length).toBeGreaterThan(0);
        });

        it("project filter limits which projects receive the command", async () => {
            const ws = makeWorkspace(twoProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "exec_command",
                arguments: { cmd: ["echo", "hello"], project: ["alpha"] },
            });
            const data = getContent<{
                ok: boolean;
                results: Array<{ project: string }>;
            }>(result);

            expect(data.results.every((r) => r.project === "alpha")).toBe(true);
        });
    },
);

// ---------------------------------------------------------------------------
// task_run include_logs
// ---------------------------------------------------------------------------

// The `include_logs` policy mirrors `LogsDisplay`: `failed` (default) surfaces
// captured output only when a task fails, `all` always surfaces it, and `never`
// suppresses it. Omitted logs serialize to `null`, so `?? null` collapses the
// null/undefined ambiguity for the assertions below.
describe(
    "+mcp @mcp @cli (task_run include_logs)",
    {
        tags: ["mcp", "execution", "output"],
    },
    () => {
        it("omits logs for a successful task under the default (failed) policy", async () => {
            const ws = makeWorkspace(loggingTaskSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "task_run",
                arguments: { tasks: ["build"] },
            });
            const data = getContent<{
                results: Array<{ task: string; logs?: string | null }>;
            }>(result);

            const buildResult = data.results.find((r) => r.task === "build");
            expect(buildResult).toBeDefined();
            expect(buildResult?.logs ?? null).toBeNull();
        });

        it("includes a successful task's output when include_logs is 'all'", async () => {
            const ws = makeWorkspace(loggingTaskSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "task_run",
                arguments: { tasks: ["build"], include_logs: "all" },
            });
            const data = getContent<{
                results: Array<{ task: string; logs?: string | null }>;
            }>(result);

            const buildResult = data.results.find((r) => r.task === "build");
            expect(buildResult?.logs).toContain("OUT-MARK");
        });

        it("includes a failing task's output under the default (failed) policy", async () => {
            const ws = makeWorkspace(failingTaskSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "task_run",
                arguments: { tasks: ["build"] },
            });
            const data = getContent<{
                ok: boolean;
                results: Array<{
                    task: string;
                    exit_code?: number;
                    logs?: string | null;
                }>;
            }>(result);

            expect(data.ok).toBe(false);
            const buildResult = data.results.find((r) => r.task === "build");
            expect(buildResult?.exit_code).toBe(1);
            expect(buildResult?.logs).toContain("FAIL-MARK");
        });

        it("suppresses a failing task's output when include_logs is 'never'", async () => {
            const ws = makeWorkspace(failingTaskSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "task_run",
                arguments: { tasks: ["build"], include_logs: "never" },
            });
            const data = getContent<{
                ok: boolean;
                results: Array<{ task: string; logs?: string | null }>;
            }>(result);

            expect(data.ok).toBe(false);
            const buildResult = data.results.find((r) => r.task === "build");
            expect(buildResult?.logs ?? null).toBeNull();
        });
    },
);

// ---------------------------------------------------------------------------
// exec_command include_logs
// ---------------------------------------------------------------------------

// `node -e` is used so the command reliably runs (and, for the failure case,
// exits non-zero) and prints markers verbatim on every platform, unlike `echo`
// whose availability and quote-handling vary across shells.
describe(
    "+mcp @mcp @cli (exec_command include_logs)",
    {
        tags: ["mcp", "output"],
    },
    () => {
        it("includes command output in logs when include_logs is 'all'", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "exec_command",
                arguments: {
                    cmd: ["node", "-e", "console.log('EXEC-LOG-MARK')"],
                    include_logs: "all",
                },
            });
            const data = getContent<{
                ok: boolean;
                results: Array<{ logs?: string | null }>;
            }>(result);

            expect(data.ok).toBe(true);
            expect(
                data.results.some((r) =>
                    (r.logs ?? "").includes("EXEC-LOG-MARK"),
                ),
            ).toBe(true);
        });

        it("captures a failing command's output under the default (failed) policy", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "exec_command",
                arguments: {
                    cmd: [
                        "node",
                        "-e",
                        "console.log('EXEC-FAIL-MARK'); process.exit(1)",
                    ],
                },
            });
            const data = getContent<{
                ok: boolean;
                results: Array<{ logs?: string | null }>;
            }>(result);

            expect(data.ok).toBe(false);
            expect(
                data.results.some((r) =>
                    (r.logs ?? "").includes("EXEC-FAIL-MARK"),
                ),
            ).toBe(true);
        });

        it("omits a successful command's output under the default (failed) policy", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const result = await client.callTool({
                name: "exec_command",
                arguments: {
                    cmd: ["node", "-e", "console.log('EXEC-QUIET-MARK')"],
                },
            });
            const data = getContent<{
                ok: boolean;
                results: Array<{ logs?: string | null }>;
            }>(result);

            expect(data.ok).toBe(true);
            expect(data.results.every((r) => (r.logs ?? null) === null)).toBe(
                true,
            );
        });
    },
);

// ---------------------------------------------------------------------------
// task_run cached (replayed) logs
// ---------------------------------------------------------------------------

// `task_run` leaves `output_cached_logs` unset, so the replayed cache-hit
// facet falls back to `include_logs` (see omni_mcp_core::tools::task). Reusing
// the same workspace across calls persists the on-disk cache, so the second
// `build` is served from the cache and its logs come from the replay path
// (`is_replay: true`) rather than a fresh execution.
describe(
    "+mcp @mcp @cli (task_run cached logs)",
    {
        tags: ["mcp", "caching", "output"],
    },
    () => {
        // Runs the `build` task and returns its per-task summary. Omitting
        // `includeLogs` exercises the default (`failed`) policy.
        async function runBuild(
            client: Client,
            includeLogs?: "all" | "failed" | "never",
        ): Promise<{ task: string; logs?: string | null } | undefined> {
            const args: Record<string, unknown> = { tasks: ["build"] };
            if (includeLogs) {
                args.include_logs = includeLogs;
            }
            const result = await client.callTool({
                name: "task_run",
                arguments: args,
            });
            const data = getContent<{
                results: Array<{ task: string; logs?: string | null }>;
            }>(result);
            return data.results.find((r) => r.task === "build");
        }

        it("replays a cached task's output when include_logs is 'all'", async () => {
            const ws = makeWorkspace(cachedLoggingTaskSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const first = await runBuild(client, "all");
            expect(first?.logs).toContain("RUN-MARK-1");

            // Served from the cache: the logs are the replayed first-run output.
            // A fresh re-execution would increment the nonce and print RUN-MARK-2.
            const cached = await runBuild(client, "all");
            expect(cached?.logs).toContain("RUN-MARK-1");
            expect(cached?.logs ?? "").not.toContain("RUN-MARK-2");
        });

        it("suppresses a cached task's output when include_logs is 'never'", async () => {
            const ws = makeWorkspace(cachedLoggingTaskSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const first = await runBuild(client, "all");
            expect(first?.logs).toContain("RUN-MARK-1");

            const cached = await runBuild(client, "never");
            expect(cached?.logs ?? null).toBeNull();

            // The `never` run must not have re-executed the task: a later `all` run
            // still replays RUN-MARK-1, proving the suppressed run was a genuine
            // cache hit rather than a fresh (also-suppressed) execution.
            const replay = await runBuild(client, "all");
            expect(replay?.logs).toContain("RUN-MARK-1");
            expect(replay?.logs ?? "").not.toContain("RUN-MARK-2");
        });

        it("omits a cached successful task's output under the default (failed) policy", async () => {
            const ws = makeWorkspace(cachedLoggingTaskSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const first = await runBuild(client, "all");
            expect(first?.logs).toContain("RUN-MARK-1");

            // Cache hit + successful task under the default `failed` policy: the
            // replayed output is not surfaced.
            const cached = await runBuild(client);
            expect(cached?.logs ?? null).toBeNull();

            const replay = await runBuild(client, "all");
            expect(replay?.logs).toContain("RUN-MARK-1");
            expect(replay?.logs ?? "").not.toContain("RUN-MARK-2");
        });
    },
);

// ---------------------------------------------------------------------------
// task_run force
// ---------------------------------------------------------------------------

// `force` mirrors the CLI's `--force` values (`all | failed | none`). The
// nonce task prints `RUN-MARK-<n>`, so a fresh execution is distinguishable
// from a cache replay by the logged number.
describe(
    "+mcp @mcp @cli (task_run force)",
    {
        tags: ["mcp", "caching", "execution"],
    },
    () => {
        async function runBuild(
            client: Client,
            force?: unknown,
        ): Promise<{ logs: string; exitCode: number | undefined }> {
            const args: Record<string, unknown> = {
                tasks: ["build"],
                include_logs: "all",
            };
            if (force !== undefined) {
                args.force = force;
            }
            const result = await client.callTool({
                name: "task_run",
                arguments: args,
            });
            const data = getContent<{
                results: Array<{
                    task: string;
                    exit_code?: number;
                    logs?: string | null;
                }>;
            }>(result);
            const build = data.results.find((r) => r.task === "build");
            return { logs: build?.logs ?? "", exitCode: build?.exit_code };
        }

        it("force: 'all' re-executes a cached task", async () => {
            const ws = makeWorkspace(cachedLoggingTaskSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            expect((await runBuild(client)).logs).toContain("RUN-MARK-1");
            expect((await runBuild(client, "all")).logs).toContain(
                "RUN-MARK-2",
            );
        });

        it("force: 'none' uses the cache", async () => {
            const ws = makeWorkspace(cachedLoggingTaskSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            expect((await runBuild(client)).logs).toContain("RUN-MARK-1");
            const cached = await runBuild(client, "none");
            expect(cached.logs).toContain("RUN-MARK-1");
            expect(cached.logs).not.toContain("RUN-MARK-2");
        });

        it("force: 'failed' re-runs a task that failed last time", async () => {
            const ws = makeWorkspace(failsOnceTaskSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const first = await runBuild(client);
            expect(first.logs).toContain("RUN-MARK-1");
            expect(first.exitCode).toBe(1);

            const rerun = await runBuild(client, "failed");
            expect(rerun.logs).toContain("RUN-MARK-2");
            expect(rerun.exitCode).toBe(0);
        });

        it("force: 'none' replays a task that failed last time", async () => {
            const ws = makeWorkspace(failsOnceTaskSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            expect((await runBuild(client)).logs).toContain("RUN-MARK-1");

            const replay = await runBuild(client, "none");
            expect(replay.logs).toContain("RUN-MARK-1");
            expect(replay.logs).not.toContain("RUN-MARK-2");
            expect(replay.exitCode).toBe(1);
        });

        it("force: 'failed' uses the cache for a task that succeeded", async () => {
            const ws = makeWorkspace(cachedLoggingTaskSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            expect((await runBuild(client)).logs).toContain("RUN-MARK-1");
            const cached = await runBuild(client, "failed");
            expect(cached.logs).toContain("RUN-MARK-1");
            expect(cached.logs).not.toContain("RUN-MARK-2");
        });

        it("rejects boolean and unknown force values", async () => {
            const ws = makeWorkspace(cachedLoggingTaskSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            for (const force of [true, false, "bogus"]) {
                await expect(
                    client.callTool({
                        name: "task_run",
                        arguments: { tasks: ["build"], force },
                    }),
                ).rejects.toThrow(Error);
            }
        });
    },
);

function denoAvailable(): boolean {
    try {
        return (
            spawnSync("deno", ["--version"], { stdio: "ignore" }).status === 0
        );
    } catch {
        return false;
    }
}

// The three fixed tool-subsystem entries (`tool_list` / `tool_inspect` /
// `tool_run`) exposed regardless of how many workspace tools exist. Exercises
// the full MCP round trip: list a discovered tool, inspect its own input schema,
// then run it and read back the captured JSON return value.
function mcpToolWorkspace(): WorkspaceSpec {
    return {
        workspace: {
            projects: ["**"],
            tools: [{ source: "local", path: "tools/**" }],
        },
        files: {
            "tools/greet/tool.omni.yaml": `type: js
name: greet
description: Greet a user
entrypoint: ./index.mjs
inputs:
  - type: string
    name: who
`,
            "tools/greet/index.mjs": `export default function (ctx) {
    return { greeting: \`hello \${ctx.inputs.who}\` };
}
`,
            "tools/writer/tool.omni.yaml": `type: js
name: writer
description: Write a string to a path via the enforced sys
entrypoint: ./index.mjs
inputs:
  - type: string
    name: path
`,
            "tools/writer/index.mjs": `export default async function (ctx) {
    await ctx.sys.fs.writeStringToFile(ctx.inputs.path, "ok");
    return { wrote: ctx.inputs.path };
}
`,
            "sub/.keep": "",
        },
    };
}

describe.runIf(denoAvailable())(
    "+mcp @mcp @cli (tools)",
    {
        tags: ["mcp", "tool"],
        timeout: 60_000,
    },
    () => {
        it("lists, inspects, and runs a workspace tool over MCP", async () => {
            const ws = makeWorkspace(mcpToolWorkspace());
            const { client } = await connectMcp({ cwd: ws.cwd });

            // The fixed tool entries are advertised regardless of workspace tools.
            const listed = await client.listTools();
            const names = listed.tools.map((t) => t.name);
            expect(names).toContain("tool_list");
            expect(names).toContain("tool_inspect");
            expect(names).toContain("tool_run");
            // Individual workspace tools are never injected as MCP tools.
            expect(names).not.toContain("greet");

            const list = getContent<{
                tools: Array<{ name: string; description?: string | null }>;
            }>(await client.callTool({ name: "tool_list", arguments: {} }));
            expect(list.tools.map((t) => t.name)).toContain("greet");

            const inspect = getContent<{
                name: string;
                input_schema: { properties?: Record<string, unknown> };
            }>(
                await client.callTool({
                    name: "tool_inspect",
                    arguments: { name: "greet" },
                }),
            );
            expect(inspect.name).toBe("greet");
            expect(inspect.input_schema.properties).toHaveProperty("who");

            const run = getContent<{ result: { greeting: string } }>(
                await client.callTool({
                    name: "tool_run",
                    arguments: {
                        name: "greet",
                        input_values: { who: "world" },
                    },
                }),
            );
            expect(run.result).toEqual({ greeting: "hello world" });
        });

        it("resolves a tool's relative writes against working_dir", async () => {
            const ws = makeWorkspace(mcpToolWorkspace());
            const { client } = await connectMcp({ cwd: ws.cwd });

            getContent<{ result: unknown }>(
                await client.callTool({
                    name: "tool_run",
                    arguments: {
                        name: "writer",
                        input_values: { path: "out.txt" },
                        working_dir: "sub",
                    },
                }),
            );
            expect(ws.read("sub/out.txt")).toBe("ok");
        });
    },
);

describe(
    "+mcp @mcp (code_explain and code resources)",
    { tags: ["mcp"] },
    () => {
        it("`code_explain` returns the registry entry for an error code and a notice code", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const error = getContent<Record<string, any>>(
                await client.callTool({
                    name: "code_explain",
                    arguments: { code: "meta.filter_failed" },
                }),
            );
            expect(error.kind).toBe("error");
            expect(error.audience).toBe("user");
            expect(error.related).toContain("meta.filter_excluded");

            const notice = getContent<Record<string, any>>(
                await client.callTool({
                    name: "code_explain",
                    arguments: { code: "sandbox.os_disabled" },
                }),
            );
            expect(notice.kind).toBe("notice");
            expect(notice.level).toBe("warn");
            expect(notice.essential).toBe(true);
            expect(typeof notice.stable).toBe("boolean");
        });

        it("`code_explain` on an unknown code is an error that lists close matches", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const error = (await client
                .callTool({
                    name: "code_explain",
                    arguments: { code: "meta.filter_faild" },
                })
                .then(
                    () => undefined,
                    (e: unknown) => e,
                )) as { code: number; data: any } | undefined;

            expect(error?.code).toBe(-32602);
            expect(error?.data.kind).toBe("code.unknown");
            expect(error?.data.details.close_matches).toContain(
                "meta.filter_failed",
            );
        });

        it("`code_list` lists codes and filters by kind", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const list = async (args: Record<string, unknown>) =>
                getContent<{ codes: Array<{ code: string; kind: string }> }>(
                    await client.callTool({
                        name: "code_list",
                        arguments: args,
                    }),
                ).codes;

            const all = await list({});
            const errors = await list({ kind: "error" });
            const notices = await list({ kind: "notice" });

            expect(errors.length + notices.length).toBe(all.length);
            expect(errors.every((c) => c.kind === "error")).toBe(true);
            expect(notices.every((c) => c.kind === "notice")).toBe(true);
            expect(all.map((c) => c.code)).toContain("meta.filter_excluded");
            expect(all.map((c) => c.code)).toEqual(
                all.map((c) => c.code).toSorted(),
            );
        });

        it("`code_list` matches `omni code list --format json`", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const cli = await runOmni(["code", "list", "--format", "json"]);
            const tool = getContent<{ codes: unknown[] }>(
                await client.callTool({ name: "code_list", arguments: {} }),
            );

            expect(JSON.parse(cli.stdout)).toEqual(tool.codes);
        });

        it("`omni://codes/<code>` returns the same entry as the tool", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const tool = getContent<Record<string, any>>(
                await client.callTool({
                    name: "code_explain",
                    arguments: { code: "meta.filter_excluded" },
                }),
            );
            const resource = await client.readResource({
                uri: "omni://codes/meta.filter_excluded",
            });
            const first = resource.contents[0] as { text: string };
            expect(JSON.parse(first.text)).toEqual(tool);

            const { resources } = await client.listResources();
            expect(resources.map((r) => r.uri)).toContain(
                "omni://codes/meta.filter_excluded",
            );
            const { resourceTemplates } = await client.listResourceTemplates();
            expect(resourceTemplates.map((t) => t.uriTemplate)).toContain(
                "omni://codes/{code}",
            );
        });

        it("dry runs return the redacted command per task", async () => {
            const ws = makeWorkspace(singleProjectSpec());
            const { client } = await connectMcp({ cwd: ws.cwd });

            const data = getContent<{
                results: Array<{ command?: string }>;
            }>(
                await client.callTool({
                    name: "task_run",
                    arguments: { tasks: ["build"], dry_run: true },
                }),
            );
            expect(data.results.length).toBeGreaterThan(0);
            expect(typeof data.results[0]?.command).toBe("string");
        });
    },
);

// ---------------------------------------------------------------------------
// plugin_list / plugin_inspect / project_config include_plugins
// ---------------------------------------------------------------------------

function pluginInspectionSpec(): WorkspaceSpec {
    return {
        workspace: {
            projects: ["packages/*"],
            plugins: [{ source: "builtin", name: "@omni/javascript" }],
        },
        files: {
            "package.json": JSON.stringify({
                workspaces: ["packages/*"],
                packageManager: "pnpm@9.1.0",
            }),
            "packages/app/package.json": JSON.stringify({ name: "app" }),
        },
    };
}

describe(
    "+mcp @mcp @cli (plugin inspection)",
    {
        tags: ["mcp"],
    },
    () => {
        it.skipIf(!BUILTIN_DISCOVERY_SUPPORTED)(
            "lists and inspects the accepted plugin pass",
            async () => {
                const ws = makeWorkspace(pluginInspectionSpec());
                const { client } = await connectMcp({ cwd: ws.cwd });

                const list = getContent<{
                    availability: string;
                    plugins: Array<{ effective_id: string }>;
                }>(
                    await client.callTool({
                        name: "plugin_list",
                        arguments: {},
                    }),
                );
                expect(list.availability).toBe("available");
                expect(
                    list.plugins.some(
                        (p) => p.effective_id === "@omni/javascript",
                    ),
                ).toBe(true);

                const inspected = getContent<{
                    availability: string;
                    inspection: {
                        activations: Array<{ effective_id: string }>;
                        roots: Array<{ project_name?: string }>;
                    };
                }>(
                    await client.callTool({
                        name: "plugin_inspect",
                        arguments: {},
                    }),
                );
                expect(inspected.availability).toBe("available");
                expect(
                    inspected.inspection.activations.map((a) => a.effective_id),
                ).toContain("@omni/javascript");
                expect(
                    inspected.inspection.roots.map((r) => r.project_name),
                ).toContain("app");
            },
        );

        it.skipIf(!BUILTIN_DISCOVERY_SUPPORTED)(
            "does not dump configured plugin option values",
            async () => {
                const ws = makeWorkspace({
                    workspace: {
                        projects: ["packages/*"],
                        redact: { inputs: { only: ["scripts"] } },
                        plugins: [
                            {
                                source: "builtin",
                                name: "@omni/javascript",
                                modules: {
                                    project_discovery: {
                                        apply: ["./s3/apply.omni.yaml"],
                                        options: {
                                            scripts: {
                                                exclude: {
                                                    append: ["s3"],
                                                },
                                            },
                                        },
                                    },
                                },
                            },
                        ],
                    },
                    files: {
                        "package.json": JSON.stringify({
                            workspaces: ["packages/*"],
                            packageManager: "pnpm@9.1.0",
                        }),
                        "packages/app/package.json": JSON.stringify({
                            name: "app",
                        }),
                        "s3/apply.omni.yaml":
                            'tasks:\n  missing:\n    exec: "true"\n',
                    },
                });
                const { client } = await connectMcp({ cwd: ws.cwd });
                const inspected = getContent<Record<string, unknown>>(
                    await client.callTool({
                        name: "plugin_inspect",
                        arguments: {},
                    }),
                );
                const serialized = JSON.stringify(inspected);
                expect(serialized).toContain("<redacted>/apply.omni.yaml");
                expect(serialized).not.toContain('"s3/apply.omni.yaml"');
                expect(serialized).toContain("declared_scopes");
            },
        );

        it.skipIf(!BUILTIN_DISCOVERY_SUPPORTED)(
            "includes plugins in project_config only when requested",
            async () => {
                const ws = makeWorkspace(pluginInspectionSpec());
                const { client } = await connectMcp({ cwd: ws.cwd });

                const plain = getContent<Record<string, unknown>>(
                    await client.callTool({
                        name: "project_config",
                        arguments: { name: "app" },
                    }),
                );
                expect(plain).not.toHaveProperty("plugins");

                const flagged = getContent<{
                    name: string;
                    plugins: { availability: string };
                }>(
                    await client.callTool({
                        name: "project_config",
                        arguments: { name: "app", include_plugins: true },
                    }),
                );
                expect(flagged.name).toBe("app");
                expect(flagged.plugins.availability).toBe("available");
            },
        );
    },
);
