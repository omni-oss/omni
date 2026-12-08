import { describe, expect, it } from "vitest";

import { makeWorkspace, runOmni } from "@/harness";

const BUILTIN_DISCOVERY_SUPPORTED = process.platform !== "darwin";

const spec = {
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

describe("+plugin @plugin @e2e (P12 inspection)", () => {
    it.skipIf(!BUILTIN_DISCOVERY_SUPPORTED)(
        "lists the enabled builtin activation as JSON",
        async () => {
            const ws = makeWorkspace(spec);
            const result = await runOmni(["plugin", "list", "--json"], {
                cwd: ws.cwd,
            });
            expect(result).toHaveSucceeded();
            const response = JSON.parse(result.stdout);
            expect(response.availability).toBe("available");
            const activation = response.plugins.find(
                (plugin: { effective_id: string }) =>
                    plugin.effective_id === "@omni/javascript",
            );
            expect(activation).toMatchObject({
                canonical_name: "@omni/javascript",
                version: "0.1.0",
                runtime: "native",
                negotiated_api: "0.1.0",
            });
            expect(activation.artifact_manifest_digest).toMatch(
                /^[0-9a-f]{64}$/,
            );
        },
    );

    it.skipIf(!BUILTIN_DISCOVERY_SUPPORTED)(
        "inspects the accepted pass and its roots",
        async () => {
            const ws = makeWorkspace(spec);
            const result = await runOmni(["plugin", "inspect", "--json"], {
                cwd: ws.cwd,
            });
            expect(result).toHaveSucceeded();
            const response = JSON.parse(result.stdout);
            expect(response.availability).toBe("available");
            expect(response.inspection.activations).toEqual(
                expect.arrayContaining([
                    expect.objectContaining({
                        effective_id: "@omni/javascript",
                        declared: expect.objectContaining({
                            package_systems: expect.objectContaining({
                                publishes: ["npm"],
                            }),
                        }),
                    }),
                ]),
            );
            expect(response.inspection.roots).toEqual(
                expect.arrayContaining([
                    expect.objectContaining({
                        project_name: "app",
                    }),
                ]),
            );
        },
    );
});

describe("+plugin @plugin @e2e (human output)", () => {
    it.skipIf(!BUILTIN_DISCOVERY_SUPPORTED)(
        "prints compact list and inspect summaries",
        async () => {
            const ws = makeWorkspace(spec);
            const list = await runOmni(["plugin", "list"], { cwd: ws.cwd });
            expect(list).toHaveSucceeded();
            expect(list.stdout).toContain("@omni/javascript");
            expect(list.stdout).toContain("ready");

            const inspect = await runOmni(["plugin", "inspect"], {
                cwd: ws.cwd,
            });
            expect(inspect).toHaveSucceeded();
            expect(inspect.stdout).toContain("activation @omni/javascript");
            expect(inspect.stdout).toContain(
                "scope include: @project/package.json",
            );
            expect(inspect.stdout).toContain("task cache:");
        },
    );
});

describe("+plugin @plugin @e2e (redaction)", () => {
    it.skipIf(!BUILTIN_DISCOVERY_SUPPORTED)(
        "does not dump configured plugin option values",
        async () => {
            const redacted = {
                ...spec,
                workspace: {
                    ...spec.workspace,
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
            };
            const ws = makeWorkspace({
                ...redacted,
                files: {
                    ...redacted.files,
                    "s3/apply.omni.yaml":
                        'tasks:\n  missing:\n    exec: "true"\n',
                },
            });
            const result = await runOmni(["plugin", "inspect", "--json"], {
                cwd: ws.cwd,
            });
            expect(result).toHaveSucceeded();
            expect(result.stdout).toContain("<redacted>/apply.omni.yaml");
            expect(result.stdout).not.toContain('"s3/apply.omni.yaml"');
            expect(result.stdout).toContain("declared_scopes");
            expect(result.stdout).toContain("field_provenance");
        },
    );
});

describe("+plugin @plugin @e2e (unavailable TOML)", () => {
    it.skipIf(!BUILTIN_DISCOVERY_SUPPORTED)(
        "serializes an empty report without artifact or negotiation",
        async () => {
            const ws = makeWorkspace({
                workspace: { projects: ["packages/*"] },
                files: {
                    "package.json": JSON.stringify({
                        workspaces: ["packages/*"],
                        packageManager: "pnpm@9.1.0",
                    }),
                    "packages/app/package.json": JSON.stringify({
                        name: "app",
                    }),
                    "packages/app/project.omni.yaml": "name: app\n",
                },
            });
            const result = await runOmni(
                ["project", "print-config", "app", "--plugins", "-f", "toml"],
                { cwd: ws.cwd },
            );
            expect(result).toHaveSucceeded();
            expect(result.stdout).toContain("availability");
            expect(result.stdout).toContain('availability = "available"');
            expect(result.stdout).not.toContain(
                "[plugins.inspection.activations",
            );
            expect(result.stdout).not.toContain(
                "[plugins.inspection.negotiation",
            );
        },
    );
});

describe("+plugin @plugin @e2e (diagnostics)", () => {
    it.skipIf(!BUILTIN_DISCOVERY_SUPPORTED)(
        "reports an undeclared dependency slot as a binding failure",
        async () => {
            const ws = makeWorkspace({
                workspace: {
                    projects: ["packages/*"],
                    plugins: [
                        {
                            source: "builtin",
                            name: "@omni/javascript",
                            modules: {
                                project_discovery: {
                                    dependency_bindings: {
                                        javascript: "@omni/javascript",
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
                    "packages/app/project.omni.yaml": "name: app\n",
                },
            });
            const result = await runOmni(["project", "list"], { cwd: ws.cwd });
            expect(result.exitCode).toBe(2);
            expect(result.stderr).toContain("error[workspace.plugin_binding]");
            expect(result.stderr).toContain("dependency_bindings");
        },
    );
});

describe("+plugin @plugin @e2e (project config flag)", () => {
    it.skipIf(!BUILTIN_DISCOVERY_SUPPORTED)(
        "appends the plugin inspection report only when requested",
        async () => {
            const ws = makeWorkspace(spec);
            const plain = await runOmni(
                ["project", "print-config", "app", "-f", "json"],
                { cwd: ws.cwd },
            );
            expect(plain).toHaveSucceeded();
            expect(JSON.parse(plain.stdout)).not.toHaveProperty("plugins");

            const flagged = await runOmni(
                ["project", "print-config", "app", "--plugins", "-f", "json"],
                { cwd: ws.cwd },
            );
            expect(flagged).toHaveSucceeded();
            const response = JSON.parse(flagged.stdout);
            expect(response.config.name).toBe("app");
            expect(response.plugins.availability).toBe("available");
            expect(response.plugins.inspection.activations).toEqual(
                expect.arrayContaining([
                    expect.objectContaining({
                        effective_id: "@omni/javascript",
                    }),
                ]),
            );

            for (const format of ["yaml", "toml"] as const) {
                const rendered = await runOmni(
                    [
                        "project",
                        "print-config",
                        "app",
                        "--plugins",
                        "-f",
                        format,
                    ],
                    { cwd: ws.cwd },
                );
                expect(rendered).toHaveSucceeded();
                expect(rendered.stdout).toContain("availability");
                expect(rendered.stdout).toContain("@omni/javascript");
                expect(rendered.stdout).not.toContain("null");
            }
        },
    );
});
