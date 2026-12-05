/**
 * RFC 0024 F03.4: digest baselines for reference shapes whose duplicate
 * handling the alias graph rework touches. The literals were captured from the
 * pre-alias base (c7aa81fc) and must not change: the `has_connected_node` fix
 * is behavior-preserving for graphs built from configuration.
 *
 * Re-pinned once, for the cache key version and effective-task leaves (RFC 0024
 * F06.3), then again for R09 object-only task declarations, then again for the
 * task-origin leaf (RFC 0024 P08.3). The task shape and
 * the explicit upstream edge now hash from the object form rather than the
 * removed shorthand. The `pins the pre-alias digest` titles are kept to show
 * the alias rework itself was behavior-preserving.
 * Previous values (project, workspace) in the order of `shapes`:
 * 3M9DWKis..., ENLb7XWm...; 4ZiG86Vx..., GZWXMkWs...; 8gHuiuWe..., Gp2MLnbo...;
 * ERnE44bi..., 42fp2pps...; EGPmChrH..., 7uEjX3hs...; (null), GFCktRQT...;
 * (null), 7xzGwFMZ...; (null), 5YWMKEpU....
 */

import { describe, expect, it } from "vitest";

import { makeWorkspace, runOmni } from "@/harness";

function shape(def: Record<string, unknown>) {
    return makeWorkspace({
        workspace: { projects: ["**"] },
        projects: {
            up: {
                name: "up",
                tasks: {
                    x: {
                        exec: 'echo "x"',
                        dependencies: { append: ["^x"] },
                    },
                },
            },
            down: {
                name: "down",
                dependencies: ["up"],
                tasks: { t: { exec: 'echo "t"', ...def } as never },
            },
        },
    });
}

async function digest(cwd: string, args: string[]) {
    const result = await runOmni(["hash", "-r", ...args], { cwd });
    return result;
}

const shapes: Array<{
    label: string;
    def: Record<string, unknown>;
    project: string | null;
    workspace: string;
}> = [
    {
        label: "dependency `^x` then explicit `up#x`",
        def: { dependencies: ["^x", "up#x"] },
        project: "8JvYsgkkaLEXNpGtq35TibfwfU79bESyUQSoznaNkFWx",
        workspace: "6iC9TnLoACLU2ctifyytWxg7KNnRJMcZARZYFRFfZhCR",
    },
    {
        label: "dependency explicit `up#x` then `^x`",
        def: { dependencies: ["up#x", "^x"] },
        project: "6aDjhge4EowwJtuVHV4m2mq9kU8FKzyxCVjK4zhin1LS",
        workspace: "6H8BvfisvvRehRrDZfEGMQL5X6t1YCrcCuRA3BAB54wv",
    },
    {
        label: "explicit-only duplicate dependency",
        def: { dependencies: ["up#x", "up#x"] },
        project: "EcjfyFHVCKh4UUBmX5JHCEkxn3NyDre3M7s3KcyVKzD7",
        workspace: "6Zb5aGRM4VgJjP3vesSWx1Jgh5FVRxYpgPBnHJeDXzDG",
    },
    {
        label: "single explicit dependency",
        def: { dependencies: ["up#x"] },
        project: "9vREaZTnUQUR57VpYBCcqbU485uensEHdrRdYG5j5tox",
        workspace: "Ab15uRqVJfH9YyLKqYCrQh38gb3f3wsCQdNPoT8WjqH1",
    },
    {
        label: "`with` explicit `up#x` and `^x`",
        def: { with: ["up#x", "^x"] },
        project: "GBCJ6czWB3DB6pFNuMUBJ6mtB2WXvpxowwe6AoK3zmAA",
        workspace: "9G85n7jHzoXaRzYbHJ3VNwy7Z3pAHnJJftzgNg2du5nF",
    },
    {
        label: "`with: up#x` plus dependency `^x`",
        def: { with: ["up#x"], dependencies: ["^x"] },
        project: null,
        workspace: "7XgdWuuYcg2TNWxwxLmtkScmZZkxk6wQ1yJKnZiNJurt",
    },
    {
        label: "`with: ^x` plus dependency `up#x`",
        def: { with: ["^x"], dependencies: ["up#x"] },
        project: null,
        workspace: "6VzzSEdi7b4R4EC3uMNkiJx6nUVJYkAGTvNbodwvEUim",
    },
    {
        label: "`with: ^x` plus dependency `^x`",
        def: { with: ["^x"], dependencies: ["^x"] },
        project: null,
        workspace: "A3bkjCy2pHScUzAWCPSmSu6ke4HryfMnu6aURi4VABdZ",
    },
];

describe("+hashing @e2e (duplicate-reference digest baselines)", () => {
    for (const { label, def, project, workspace } of shapes) {
        it(`pins the pre-alias digest for ${label}`, async () => {
            const ws = shape(def);
            const proj = await digest(ws.cwd, ["project", "down", "-t", "t"]);
            if (project === null) {
                // The project aggregate rejects a task that is both a sibling
                // and a dependent of one target, before and after the rework.
                expect(proj).not.toHaveSucceeded();
                expect(proj.stderr).toContain("task.sibling_cycle");
            } else {
                expect(proj).toHaveSucceeded();
                expect(proj.stdout.trim()).toBe(project);
            }
            const all = await digest(ws.cwd, ["workspace"]);
            expect(all).toHaveSucceeded();
            expect(all.stdout.trim()).toBe(workspace);
        });
    }
});
