/**
 * `omni remote-sources install` - prefetch and pin every remote source across
 * all subsystems into one shared, content-addressed store. Pinned to
 * `crates/omni_remote_source/*`, `crates/omni_remote_source_contributors/*`,
 * `crates/omni_api/src/operations/remote_source.rs`, and
 * `crates/omni_cli_core/src/commands/remote_source.rs`.
 */

import {
    existsSync,
    mkdtempSync,
    readdirSync,
    rmSync,
    type Dirent,
    utimesSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

import { describe, expect, it, onTestFinished } from "vitest";

import {
    makeLocalGitRepoWithAnnotatedTag,
    makeWorkspace,
    runOmni,
    skipUnlessGitCliAvailable,
} from "@/harness";

const CLONE_TIMEOUT_MS = 60_000;

/** Count `store/trees/<kind>/<slug>/<pin>` directories across every slug. */
function countCommitDirs(trees: string): number {
    const dirs = (path: string): string[] => {
        try {
            return readdirSync(path, { withFileTypes: true })
                .filter((d) => d.isDirectory())
                .map((d) => join(path, d.name));
        } catch {
            return [];
        }
    };

    return dirs(trees).flatMap(dirs).flatMap(dirs).length;
}

/** Set every `trees/<kind>/<slug>/<pin>.used` mtime so `--older-than` matches. */
function ageUsedMarkers(trees: string, when: Date): void {
    const dirs = (path: string): string[] => {
        try {
            return readdirSync(path, { withFileTypes: true })
                .filter((d) => d.isDirectory())
                .map((d) => join(path, d.name));
        } catch {
            return [];
        }
    };

    for (const kind of dirs(trees)) {
        for (const slug of dirs(kind)) {
            for (const entry of readdirSync(slug)) {
                if (entry.endsWith(".used")) {
                    utimesSync(join(slug, entry), when, when);
                }
            }
        }
    }
}

describe(
    "+remote-sources @e2e (shared store)",
    {
        tags: ["remote-sources"],
    },
    () => {
        it("plugin install failures keep stable diagnostic codes", async (ctx) => {
            if (process.platform === "darwin") {
                ctx.skip();
                return;
            }
            const malformed = makeWorkspace({
                workspace: {
                    projects: ["**"],
                    plugins: [{ source: "local", path: "./plugin" }],
                },
                files: {
                    "plugin/plugin.omni.yaml": "name: [unterminated\n",
                },
            });
            const failed = await runOmni(
                ["remote-sources", "install", "--plugins"],
                { cwd: malformed.cwd },
            );
            expect(failed).toHaveFailed();
            expect(failed).toHaveStderrContaining(
                "plugin_source.manifest_parse",
            );

            const duplicate = makeWorkspace({
                workspace: {
                    projects: ["**"],
                    plugins: [
                        { source: "local", path: "./one" },
                        { source: "local", path: "./two" },
                    ],
                },
                files: {
                    "one/plugin.omni.yaml":
                        'name: "@acme/duplicate"\nversion: "1.0.0"\nprotocol: ">=0.1.0"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n',
                    "one/dist/plugin.wasm": "module",
                    "two/plugin.omni.yaml":
                        'name: "@acme/duplicate"\nversion: "1.0.0"\nprotocol: ">=0.1.0"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n',
                    "two/dist/plugin.wasm": "module",
                },
            });
            const duplicated = await runOmni(
                ["remote-sources", "install", "--plugins"],
                { cwd: duplicate.cwd },
            );
            expect(duplicated).toHaveFailed();
            expect(duplicated).toHaveStderrContaining(
                "plugin_source.duplicate_id",
            );
        });

        it(
            "install fetches a shared source once and a later sync reuses it",
            async (ctx) => {
                await skipUnlessGitCliAvailable(ctx);

                const repo = await makeLocalGitRepoWithAnnotatedTag({
                    files: {
                        "generator.omni.yaml": "name: shared\n",
                        "content.md": "# shared\n",
                    },
                });
                const uri = pathToFileURL(repo.url).href;

                // The same repo is referenced by both a generator source and a
                // projection source, so the second subsystem must dedupe.
                const ws = makeWorkspace({
                    workspace: {
                        projects: ["**"],
                        generators: [{ source: "git", uri, rev: "main" }],
                        projections: [
                            {
                                source: "git",
                                uri,
                                rev: "main",
                                id: "shared",
                                routes: [
                                    {
                                        strategy: "mirror",
                                        allow_git: true,
                                        allow_omni_config: true,
                                        target: "@workspace/.agents/shared",
                                    },
                                ],
                            },
                        ],
                    },
                });

                const install = await runOmni(["remote-sources", "install"], {
                    cwd: ws.cwd,
                    timeout: CLONE_TIMEOUT_MS,
                });
                expect(install).toHaveSucceeded();
                expect(install).toOutputContaining("materialized");
                expect(install).toOutputContaining("deduplicated");

                // The single committed lockfile lives at .omni/sources/lock.json,
                // and the shared store holds exactly one commit-keyed checkout.
                expect(ws.exists(".omni/sources/lock.json")).toBe(true);
                const storeGit = ws.path(".omni/sources/store/trees");
                expect(countCommitDirs(storeGit)).toBe(1);

                const lockAfterInstall = ws.read(".omni/sources/lock.json");

                // A following projection sync is a cache hit: it applies the mirror
                // but re-clones nothing and leaves the lockfile byte-identical.
                const sync = await runOmni(["projection", "sync"], {
                    cwd: ws.cwd,
                    timeout: CLONE_TIMEOUT_MS,
                });
                expect(sync).toHaveSucceeded();
                expect(ws.exists(".agents/shared/content.md")).toBe(true);

                expect(ws.read(".omni/sources/lock.json")).toBe(
                    lockAfterInstall,
                );
                expect(countCommitDirs(storeGit)).toBe(1);
            },
            CLONE_TIMEOUT_MS,
        );

        it(
            "finds a git source's own projection.omni.yaml when ignore sync hides the store",
            async (ctx) => {
                await skipUnlessGitCliAvailable(ctx);

                const repo = await makeLocalGitRepoWithAnnotatedTag({
                    files: {
                        "projection.omni.yaml": [
                            'name: "@vendor/skills"',
                            "routes:",
                            "  - strategy: mirror",
                            '    scope: "*.md"',
                            '    target: "@workspace/.agents/skills"',
                            "",
                        ].join("\n"),
                        "rust.md": "# rust\n",
                    },
                });
                const uri = pathToFileURL(repo.url).href;

                // No workspace routes: they must come from the source's manifest.
                const ws = makeWorkspace({
                    workspace: {
                        projects: ["**"],
                        projections: [
                            {
                                source: "git",
                                uri,
                                rev: "main",
                                id: "vendor-skills",
                            },
                        ],
                    },
                });

                // `ignore sync` writes `/.omni/sources/**`, which hides the
                // source store from walks that honor the workspace's ignores.
                expect(
                    await runOmni(["ignore", "sync"], { cwd: ws.cwd }),
                ).toHaveSucceeded();
                expect(ws.read(".omniignore")).toContain("/.omni/sources/**");

                const sync = await runOmni(["projection", "sync", "--update"], {
                    cwd: ws.cwd,
                    timeout: CLONE_TIMEOUT_MS,
                });
                expect(sync).toHaveSucceeded();
                // A git checkout may convert line endings (Windows autocrlf).
                expect(ws.read(".agents/skills/rust.md").trim()).toBe("# rust");
            },
            CLONE_TIMEOUT_MS,
        );

        it(
            "finds a git source's generators and tools when ignore sync hides the store",
            async (ctx) => {
                await skipUnlessGitCliAvailable(ctx);

                const repo = await makeLocalGitRepoWithAnnotatedTag({
                    files: {
                        "generator.omni.yaml":
                            "name: remote-gen\ndescription: from a git source\n",
                        "tool.omni.yaml": [
                            "type: js",
                            "name: remote-tool",
                            "entrypoint: ./index.mjs",
                            "",
                        ].join("\n"),
                        "index.mjs": "export default () => {};\n",
                    },
                });
                const uri = pathToFileURL(repo.url).href;

                const ws = makeWorkspace({
                    workspace: {
                        projects: ["**"],
                        generators: [{ source: "git", uri, rev: "main" }],
                        tools: [{ source: "git", uri, rev: "main" }],
                    },
                });

                // `ignore sync` writes `/.omni/sources/**`, which hides the
                // source store from walks that honor the workspace's ignores.
                expect(
                    await runOmni(["ignore", "sync"], { cwd: ws.cwd }),
                ).toHaveSucceeded();
                expect(ws.read(".omniignore")).toContain("/.omni/sources/**");

                const generators = await runOmni(["generator", "list"], {
                    cwd: ws.cwd,
                    timeout: CLONE_TIMEOUT_MS,
                });
                expect(generators).toHaveSucceeded();
                expect(generators).toOutputContaining("remote-gen");

                const tools = await runOmni(["tool", "list"], {
                    cwd: ws.cwd,
                    timeout: CLONE_TIMEOUT_MS,
                });
                expect(tools).toHaveSucceeded();
                expect(tools).toOutputContaining("remote-tool");
            },
            CLONE_TIMEOUT_MS,
        );

        it(
            "workspaces sharing one store never delete each other's checkouts, and a deleted store is refetched",
            async (ctx) => {
                await skipUnlessGitCliAvailable(ctx);

                const repo = await makeLocalGitRepoWithAnnotatedTag({
                    files: { "generator.omni.yaml": "name: shared\n" },
                });
                const uri = pathToFileURL(repo.url).href;
                const store = join(
                    mkdtempSync(join(tmpdir(), "omni-e2e-store-")),
                    "sources",
                );
                onTestFinished(() =>
                    rmSync(join(store, ".."), { recursive: true, force: true }),
                );
                const env = { OMNI_SOURCES_DIR: store };

                const withSource = makeWorkspace({
                    workspace: {
                        projects: ["**"],
                        generators: [{ source: "git", uri, rev: "main" }],
                    },
                });
                const withoutSource = makeWorkspace({
                    workspace: { projects: ["**"] },
                });

                expect(
                    await runOmni(["remote-sources", "install"], {
                        cwd: withSource.cwd,
                        env,
                        timeout: CLONE_TIMEOUT_MS,
                    }),
                ).toHaveSucceeded();
                expect(countCommitDirs(join(store, "trees"))).toBe(1);
                // Nothing lands in the workspace's own store.
                expect(withSource.exists(".omni/sources/store")).toBe(false);

                // An install in a workspace that references nothing used to
                // garbage-collect every checkout it did not know about.
                expect(
                    await runOmni(["remote-sources", "install"], {
                        cwd: withoutSource.cwd,
                        env,
                    }),
                ).toHaveSucceeded();
                expect(countCommitDirs(join(store, "trees"))).toBe(1);

                // The store is a disposable cache: delete it and the next use
                // refetches the pinned commit.
                // Workspace ignore rules must not hide a store outside the
                // workspace either.
                expect(
                    await runOmni(["ignore", "sync"], { cwd: withSource.cwd }),
                ).toHaveSucceeded();
                rmSync(store, { recursive: true, force: true });
                const listed = await runOmni(["generator", "list"], {
                    cwd: withSource.cwd,
                    env,
                    timeout: CLONE_TIMEOUT_MS,
                });
                expect(listed).toHaveSucceeded();
                expect(listed).toOutputContaining("shared");
                expect(countCommitDirs(join(store, "trees"))).toBe(1);
            },
            CLONE_TIMEOUT_MS,
        );

        it(
            "sources.dir in worktree.omni.yaml selects the store, and --sources-dir overrides it",
            async (ctx) => {
                await skipUnlessGitCliAvailable(ctx);

                const repo = await makeLocalGitRepoWithAnnotatedTag({
                    files: { "generator.omni.yaml": "name: shared\n" },
                });
                const uri = pathToFileURL(repo.url).href;
                const ws = makeWorkspace({
                    workspace: {
                        projects: ["**"],
                        generators: [{ source: "git", uri, rev: "main" }],
                    },
                });
                ws.write("worktree.omni.yaml", "sources:\n  dir: .store\n");
                // `undefined` lets the worktree file decide instead of the
                // harness's per-workspace isolation.
                const env = { OMNI_SOURCES_DIR: undefined };

                expect(
                    await runOmni(["remote-sources", "install"], {
                        cwd: ws.cwd,
                        env,
                        timeout: CLONE_TIMEOUT_MS,
                    }),
                ).toHaveSucceeded();
                expect(countCommitDirs(ws.path(".store/trees"))).toBe(1);

                const flagDir = join(
                    mkdtempSync(join(tmpdir(), "omni-e2e-flag-")),
                    "s",
                );
                onTestFinished(() =>
                    rmSync(join(flagDir, ".."), {
                        recursive: true,
                        force: true,
                    }),
                );
                expect(
                    await runOmni(
                        ["--sources-dir", flagDir, "remote-sources", "install"],
                        { cwd: ws.cwd, env, timeout: CLONE_TIMEOUT_MS },
                    ),
                ).toHaveSucceeded();
                expect(countCommitDirs(join(flagDir, "trees"))).toBe(1);
                expect(existsSync(ws.path(".omni/sources/store"))).toBe(false);
            },
            CLONE_TIMEOUT_MS,
        );

        it(
            "a projection from a deleted store is repaired by the next sync, whichever link kind auto chose",
            async (ctx) => {
                await skipUnlessGitCliAvailable(ctx);

                const repo = await makeLocalGitRepoWithAnnotatedTag({
                    files: { "content.md": "# shared\n" },
                });
                const uri = pathToFileURL(repo.url).href;
                const ws = makeWorkspace({
                    workspace: {
                        projects: ["**"],
                        projections: [
                            {
                                source: "git",
                                uri,
                                rev: "main",
                                id: "shared",
                                routes: [
                                    {
                                        strategy: "mirror",
                                        allow_git: true,
                                        allow_omni_config: true,
                                        target: "@workspace/.agents/shared",
                                    },
                                ],
                            },
                        ],
                    },
                });
                const sync = () =>
                    runOmni(["projection", "sync"], {
                        cwd: ws.cwd,
                        timeout: CLONE_TIMEOUT_MS,
                    });

                expect(await sync()).toHaveSucceeded();
                expect(ws.read(".agents/shared/content.md").trim()).toBe(
                    "# shared",
                );

                // `auto` links to the store (symlink) or owns independent files
                // (reflink) depending on the filesystem; either way deleting the
                // store must not leave the workspace broken after a sync.
                rmSync(ws.path(".omni/sources/store"), {
                    recursive: true,
                    force: true,
                });
                expect(await sync()).toHaveSucceeded();
                expect(ws.read(".agents/shared/content.md").trim()).toBe(
                    "# shared",
                );
                expect(
                    await runOmni(["projection", "status"], { cwd: ws.cwd }),
                ).toHaveSucceeded();
            },
            CLONE_TIMEOUT_MS,
        );

        it(
            "prune is the only command that deletes from the store, and what it deletes is refetched",
            async (ctx) => {
                await skipUnlessGitCliAvailable(ctx);

                const repo = await makeLocalGitRepoWithAnnotatedTag({
                    files: { "generator.omni.yaml": "name: shared\n" },
                });
                const uri = pathToFileURL(repo.url).href;
                const ws = makeWorkspace({
                    workspace: {
                        projects: ["**"],
                        generators: [{ source: "git", uri, rev: "main" }],
                    },
                });
                const storeGit = ws.path(".omni/sources/store/trees");
                const run = (args: string[]) =>
                    runOmni(["remote-sources", ...args], {
                        cwd: ws.cwd,
                        timeout: CLONE_TIMEOUT_MS,
                    });

                expect(await run(["install"])).toHaveSucceeded();
                expect(countCommitDirs(storeGit)).toBe(1);

                // A prune with no filter is refused rather than deleting all.
                const refused = await run(["prune", "--yes"]);
                expect(refused.exitCode).not.toBe(0);
                expect(countCommitDirs(storeGit)).toBe(1);

                // Dry run lists and deletes nothing.
                const dry = await run(["prune", "--all", "--dry-run"]);
                expect(dry).toHaveSucceeded();
                expect(dry).toOutputContaining("would prune 1 checkouts");
                expect(countCommitDirs(storeGit)).toBe(1);

                // A recent checkout is not older than a day.
                const recent = await run([
                    "prune",
                    "--older-than",
                    "1d",
                    "--yes",
                ]);
                expect(recent).toHaveSucceeded();
                expect(countCommitDirs(storeGit)).toBe(1);

                const pruned = await run(["prune", "--all", "--yes"]);
                expect(pruned).toHaveSucceeded();
                expect(pruned).toOutputContaining("Pruned 1 checkouts");
                expect(countCommitDirs(storeGit)).toBe(0);

                // The pin stays in the lockfile, so the next use refetches.
                const listed = await runOmni(["generator", "list"], {
                    cwd: ws.cwd,
                    timeout: CLONE_TIMEOUT_MS,
                });
                expect(listed).toHaveSucceeded();
                expect(listed).toOutputContaining("shared");
                expect(countCommitDirs(storeGit)).toBe(1);
            },
            CLONE_TIMEOUT_MS,
        );

        it(
            "prune --unused keeps a referenced checkout and removes an unreferenced one",
            async (ctx) => {
                await skipUnlessGitCliAvailable(ctx);

                const kept = await makeLocalGitRepoWithAnnotatedTag({
                    files: { "generator.omni.yaml": "name: kept\n" },
                });
                const dropped = await makeLocalGitRepoWithAnnotatedTag({
                    files: { "generator.omni.yaml": "name: dropped\n" },
                });
                const keptUri = pathToFileURL(kept.url).href;
                const droppedUri = pathToFileURL(dropped.url).href;
                const workspace = {
                    projects: ["**"],
                    generators: [
                        { source: "git", uri: keptUri, rev: "main" },
                        { source: "git", uri: droppedUri, rev: "main" },
                    ],
                };
                const ws = makeWorkspace({ workspace });
                const storeGit = ws.path(".omni/sources/store/trees");
                const run = (args: string[]) =>
                    runOmni(["remote-sources", ...args], {
                        cwd: ws.cwd,
                        timeout: CLONE_TIMEOUT_MS,
                    });

                expect(await run(["install"])).toHaveSucceeded();
                expect(countCommitDirs(storeGit)).toBe(2);

                // Drop the second source. Its reference goes away; its checkout
                // stays in the store until a prune reclaims it.
                ws.write("workspace.omni.yaml", {
                    ...workspace,
                    generators: [{ source: "git", uri: keptUri, rev: "main" }],
                });
                expect(await run(["install"])).toHaveSucceeded();
                expect(countCommitDirs(storeGit)).toBe(2);

                const dry = await run(["prune", "--unused", "--dry-run"]);
                expect(dry).toHaveSucceeded();
                expect(dry).toOutputContaining("would prune 1 checkouts");
                expect(dry).toOutputContaining(
                    "referenced by a registered workspace",
                );
                expect(countCommitDirs(storeGit)).toBe(2);

                const pruned = await run(["prune", "--unused", "--yes"]);
                expect(pruned).toHaveSucceeded();
                expect(pruned).toOutputContaining("Pruned 1 checkouts");
                expect(countCommitDirs(storeGit)).toBe(1);

                // The kept source still lists; the store serves it without a
                // refetch.
                const listed = await runOmni(["generator", "list"], {
                    cwd: ws.cwd,
                    timeout: CLONE_TIMEOUT_MS,
                });
                expect(listed).toHaveSucceeded();
                expect(listed).toOutputContaining("kept");
                expect(countCommitDirs(storeGit)).toBe(1);
            },
            CLONE_TIMEOUT_MS,
        );

        it(
            "prune --older-than keeps a referenced checkout unless --include-referenced",
            async (ctx) => {
                await skipUnlessGitCliAvailable(ctx);

                const repo = await makeLocalGitRepoWithAnnotatedTag({
                    files: { "generator.omni.yaml": "name: kept\n" },
                });
                const uri = pathToFileURL(repo.url).href;
                const ws = makeWorkspace({
                    workspace: {
                        projects: ["**"],
                        generators: [{ source: "git", uri, rev: "main" }],
                    },
                });
                const storeGit = ws.path(".omni/sources/store/trees");
                const run = (args: string[]) =>
                    runOmni(["remote-sources", ...args], {
                        cwd: ws.cwd,
                        timeout: CLONE_TIMEOUT_MS,
                    });

                expect(await run(["install"])).toHaveSucceeded();
                expect(countCommitDirs(storeGit)).toBe(1);

                // Make the checkout look old, after the last install wrote its
                // `.used` marker. Only reference protection can keep it now.
                ageUsedMarkers(
                    storeGit,
                    new Date(Date.now() - 40 * 24 * 60 * 60 * 1000),
                );

                // The flag is the only new surface; reject it without age/size.
                const missingFilter = await run([
                    "prune",
                    "--include-referenced",
                    "--yes",
                ]);
                expect(missingFilter.exitCode).not.toBe(0);

                const protectedDry = await run([
                    "prune",
                    "--older-than",
                    "1d",
                    "--dry-run",
                ]);
                expect(protectedDry).toHaveSucceeded();
                expect(protectedDry).toOutputContaining(
                    "referenced by a registered workspace",
                );
                expect(protectedDry).toOutputContaining("Nothing to prune");
                expect(countCommitDirs(storeGit)).toBe(1);

                const protectedRun = await run([
                    "prune",
                    "--older-than",
                    "1d",
                    "--yes",
                ]);
                expect(protectedRun).toHaveSucceeded();
                expect(protectedRun).toOutputContaining("Nothing to prune");
                expect(protectedRun).toOutputContaining(
                    "referenced by a registered workspace",
                );
                expect(protectedRun.stdout).not.toContain("Pruned ");
                expect(countCommitDirs(storeGit)).toBe(1);

                const widenedDry = await run([
                    "prune",
                    "--older-than",
                    "1d",
                    "--include-referenced",
                    "--dry-run",
                ]);
                expect(widenedDry).toHaveSucceeded();
                expect(widenedDry).toOutputContaining(
                    "would prune 1 checkouts",
                );
                expect(countCommitDirs(storeGit)).toBe(1);

                const pruned = await run([
                    "prune",
                    "--older-than",
                    "1d",
                    "--include-referenced",
                    "--yes",
                ]);
                expect(pruned).toHaveSucceeded();
                expect(pruned).toOutputContaining("Pruned 1 checkouts");
                expect(countCommitDirs(storeGit)).toBe(0);

                // The workspace still references it, so the next use refetches.
                const listed = await runOmni(["generator", "list"], {
                    cwd: ws.cwd,
                    timeout: CLONE_TIMEOUT_MS,
                });
                expect(listed).toHaveSucceeded();
                expect(listed).toOutputContaining("kept");
                expect(countCommitDirs(storeGit)).toBe(1);
            },
            CLONE_TIMEOUT_MS,
        );
    },
);
