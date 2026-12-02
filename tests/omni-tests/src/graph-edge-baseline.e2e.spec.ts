/**
 * RFC 0024 F03.4: digest baselines for reference shapes whose duplicate
 * handling the alias graph rework touches. The literals were captured from the
 * pre-alias base (c7aa81fc) and must not change: the `has_connected_node` fix
 * is behavior-preserving for graphs built from configuration.
 *
 * Re-pinned once, for the cache key version and effective-task leaves (RFC 0024
 * F06.3), then again for R09 object-only task declarations. The task shape and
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
        project: "9yHj7i8E61KQP3EQWAiBJzcc5DkXKJCm4jjMv4ZqpT9j",
        workspace: "6TnpSTDxGcw4SASCL1oRye5Vx277qUoCmBiroHZ3HhWY",
    },
    {
        label: "dependency explicit `up#x` then `^x`",
        def: { dependencies: ["up#x", "^x"] },
        project: "53GAiiQMqUvqpw9WNB7C3gw2szUDWnPWfvqVRvbDwZG8",
        workspace: "7WsW8mXA3Pu68HmmwGHc9fGF84VRfbdnZWdnrxQX53HC",
    },
    {
        label: "explicit-only duplicate dependency",
        def: { dependencies: ["up#x", "up#x"] },
        project: "Gd1Ahzdj5imVyqye2Yq7haDQX96CpJTeyq1C4nFk5DVq",
        workspace: "3XzDxWZCvQed6qzrKMiVQr3L9xgZJQySYkpRboomgGfs",
    },
    {
        label: "single explicit dependency",
        def: { dependencies: ["up#x"] },
        project: "4L65yb7F5xWJdZDa1vNMPDcPwxtXMtDU9dByuRkq65fd",
        workspace: "gq9kv8VqajfPicsdxgUMfFiXKqjavDdLYTfVdJxxzZN",
    },
    {
        label: "`with` explicit `up#x` and `^x`",
        def: { with: ["up#x", "^x"] },
        project: "9ssx3zcUAQ8XgEUwN6fpXGecXTNAnV1f7CM29bvUWyXY",
        workspace: "CHcZg28H3kBP4azPpEi9WRxHBuoRGnFwannybJ5krtxD",
    },
    {
        label: "`with: up#x` plus dependency `^x`",
        def: { with: ["up#x"], dependencies: ["^x"] },
        project: null,
        workspace: "GzPkdZe3gUoVPiKhefaCiSyEwCfnDxFbj9XrEKvfucp7",
    },
    {
        label: "`with: ^x` plus dependency `up#x`",
        def: { with: ["^x"], dependencies: ["up#x"] },
        project: null,
        workspace: "9h9rSM1dSy4bh7tvErgMYS2Xw2CUHG4fAwrWfACAeNMt",
    },
    {
        label: "`with: ^x` plus dependency `^x`",
        def: { with: ["^x"], dependencies: ["^x"] },
        project: null,
        workspace: "5PsLqEhwp7mCwjs9VNzhmpzbJ11Q58nsgbkkGCPV52sH",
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
