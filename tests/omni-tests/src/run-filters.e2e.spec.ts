/**
 * `omni run` shared filtering/flags (the flattened `RunArgs`, also used by
 * `omni exec`): project/dir/meta filters, dry-run, concurrency, `-a/--arg`
 * injection, UI mode, `--result` output, retry overrides, and the execution
 * summary. Pinned to `crates/omni_cli_core/src/commands/common_args.rs` and
 * `crates/omni_cli_core/src/commands/utils.rs`.
 */

import { describe, expect, it } from "vitest";

import { makeWorkspace, runOmni, type WorkspaceSpec } from "@/harness";

/** Two named projects whose `build` echoes a distinct, project-specific marker. */
function distinctBuildsSpec(): WorkspaceSpec {
    return {
        workspace: { projects: ["**"] },
        projects: {
            app: {
                name: "app",
                tasks: { build: { exec: 'echo "BUILD-APP"' } },
            },
            other: {
                name: "other",
                tasks: { build: { exec: 'echo "BUILD-OTHER"' } },
            },
        },
    };
}

describe("+run-filters @e2e (project & dir filters)", () => {
    it("`-p/--project` limits execution to matching projects", async () => {
        const ws = makeWorkspace(distinctBuildsSpec());

        const result = await runOmni(
            ["run", "build", "-p", "app", "--output-logs=all"],
            {
                cwd: ws.cwd,
            },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("BUILD-APP");
        expect(result.stdout).not.toContain("BUILD-OTHER");
    });

    it("`--dir` limits execution to projects under matching directories", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                "svc/api": {
                    name: "api",
                    tasks: { build: { exec: 'echo "BUILD-API"' } },
                },
                other: {
                    name: "other",
                    tasks: { build: { exec: 'echo "BUILD-OTHER"' } },
                },
            },
        });

        const result = await runOmni(
            ["run", "build", "--dir", "svc/**", "--output-logs=all"],
            {
                cwd: ws.cwd,
            },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("BUILD-API");
        expect(result.stdout).not.toContain("BUILD-OTHER");
    });
});

describe("+run-filters @e2e (dry run)", () => {
    it("`-d/--dry-run` prints the plan without executing tasks", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        build: {
                            exec: `node -e "require('fs').writeFileSync('dry-ran.txt', 'DRY-MARK')"`,
                        },
                    },
                },
            },
        });

        const result = await runOmni(["run", "build", "-d"], { cwd: ws.cwd });

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("Executing task 'app#build':");
        expect(result).toOutputContaining("dry-ran.txt");
        // Completion is reported through the same lifecycle event as a real
        // run, so the CLI prints the same status line.
        expect(result).toHaveStderrContaining("Executed task 'app#build'");
        // The command never runs, so it never creates its side-effect file.
        expect(ws.exists("app/dry-ran.txt")).toBe(false);
    });

    it("`-d/--dry-run` prints the command with dynamic args expanded", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        greet: {
                            exec: `node -e "require('fs').writeFileSync('{{ args.out }}', 'GREET-RAN')"`,
                        },
                    },
                },
            },
        });

        const result = await runOmni(
            ["run", "greet", "-a", "out=dry-ran.txt", "-d", "--force"],
            { cwd: ws.cwd },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("Executing task 'app#greet':");
        expect(result).toOutputContaining("dry-ran.txt");
        // The template is rendered, not echoed back raw.
        expect(result.stdout).not.toContain("{{ args.out }}");
        expect(ws.exists("app/dry-ran.txt")).toBe(false);
    });

    it("`-d/--dry-run` does not print expanded env secrets", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        login: {
                            exec: `node -e "require('fs').writeFileSync('token.txt', process.argv[1])" $TOKEN {{ env.TOKEN }}`,
                            env: { vars: { TOKEN: "super-secret-token" } },
                        },
                    },
                },
            },
        });

        // `--force` skips the cache-replay path so the plan is resolved (and
        // printed) even if this task ran before.
        const result = await runOmni(["run", "login", "-d", "--force"], {
            cwd: ws.cwd,
        });

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("Executing task 'app#login':");
        // The reference is shown, but not the value it expands to at runtime.
        expect(result).toOutputContaining("$TOKEN");
        expect(result).toOutputContaining("<redacted>");
        expect(result.stdout).not.toContain("super-secret-token");
        // Dry run still never executes the task.
        expect(ws.exists("app/token.txt")).toBe(false);
    });

    it("`-d/--dry-run` keeps the real Tera branch for env conditionals", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        ready: {
                            exec: `{% if env.MODE == 'prod' %}echo ready{% else %}echo "unterminated{% endif %}`,
                            env: { vars: { MODE: "prod" } },
                        },
                    },
                },
            },
        });

        const result = await runOmni(["run", "ready", "-d", "--force"], {
            cwd: ws.cwd,
        });

        // The runnable branch is selected, so the dry run must not fail on the
        // unterminated quote from the other branch.
        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining(
            "Executing task 'app#ready': echo ready",
        );
    });

    it("`-d/--dry-run` redacts env secrets that contain whitespace", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        spaced: {
                            exec: "echo {{ env.TOKEN }}",
                            env: { vars: { TOKEN: "secret phrase" } },
                        },
                    },
                },
            },
        });

        const result = await runOmni(["run", "spaced", "-d", "--force"], {
            cwd: ws.cwd,
        });

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("<redacted>");
        // Neither half of the value may leak once shell splitting runs.
        expect(result.stdout).not.toContain("secret");
        expect(result.stdout).not.toContain("phrase");
    });

    it("`redact.args` hides declared args and nested args in a dry run", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"], redact: { args: ["api.key"] } },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        t: {
                            exec: "echo {{ args.token }} {{ args.api.key }} {{ args.plain }}",
                            args: {
                                plain: "visible-value",
                                api: { key: "apikey-secret" },
                            },
                        },
                    },
                },
            },
        });

        const result = await runOmni(
            ["run", "t", "-d", "--force", "-a", "token=sekret-token"],
            { cwd: ws.cwd },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("visible-value");
        expect(result.stdout).not.toContain("apikey-secret");
        // `token` is not declared, so it stays visible.
        expect(result).toOutputContaining("sekret-token");
    });

    it("`--redact-arg` adds to the declared args", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: { t: { exec: "echo {{ args.token }}" } },
                },
            },
        });

        const result = await runOmni(
            [
                "run",
                "t",
                "-d",
                "--force",
                "-a",
                "token=sekret-token",
                "--redact-arg",
                "token",
            ],
            { cwd: ws.cwd },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("<redacted>");
        expect(result.stdout).not.toContain("sekret-token");
    });

    it("`redact.env` `except` keeps names visible and short env values are not blanket-redacted", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    redact: { env: { all: true, except: ["OTHER"] } },
                    tasks: {
                        t: {
                            exec: "echo {{ env.TOKEN }} {{ env.OTHER }} {{ env.SHORT }}",
                            env: {
                                vars: {
                                    TOKEN: "tok-secret",
                                    OTHER: "other-value",
                                    SHORT: "1",
                                },
                            },
                        },
                    },
                },
            },
        });

        const result = await runOmni(["run", "t", "-d", "--force"], {
            cwd: ws.cwd,
        });

        expect(result).toHaveSucceeded();
        expect(result.stdout).not.toContain("tok-secret");
        expect(result).toOutputContaining("other-value");
    });

    it("`--redact none` prints a notice and shows values; `--redact all` hides args", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        t: {
                            exec: "echo {{ env.TOKEN }} {{ args.plain }}",
                            args: { plain: "plain-value" },
                            env: { vars: { TOKEN: "tok-secret" } },
                        },
                    },
                },
            },
        });

        const none = await runOmni(
            ["run", "t", "-d", "--force", "--redact", "none"],
            { cwd: ws.cwd },
        );
        expect(none).toHaveSucceeded();
        expect(none).toHaveStderrContaining("Redaction is disabled");
        expect(none).toOutputContaining("tok-secret");

        const all = await runOmni(
            ["run", "t", "-d", "--force", "--redact", "all"],
            { cwd: ws.cwd },
        );
        expect(all).toHaveSucceeded();
        expect(all.stdout).not.toContain("plain-value");
        expect(all.stdout).not.toContain("tok-secret");
    });

    it("a workspace `redact` block does not change project hashes", async () => {
        const make = (redact: Record<string, unknown> | undefined) =>
            makeWorkspace({
                workspace: { projects: ["**"], ...(redact ? { redact } : {}) },
                projects: {
                    app: {
                        name: "app",
                        tasks: { t: { exec: "echo hi" } },
                    },
                },
            });
        const hash = async (redact: Record<string, unknown> | undefined) => {
            const ws = make(redact);
            const result = await runOmni(["-q", "hash", "project", "app"], {
                cwd: ws.cwd,
            });
            expect(result).toHaveSucceeded();
            return result.stdout.trim();
        };

        const plain = await hash(undefined);
        const redacted = await hash({
            args: ["token"],
            env: { all: true, except: ["CI"] },
        });
        expect(redacted).toBe(plain);
    });

    it("rejects `redact.inputs` and `redact.mode` outside the workspace", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    redact: { inputs: ["x"] },
                    tasks: { t: { exec: "echo hi" } },
                },
            },
        });

        const result = await runOmni(["run", "t", "-d", "--force"], {
            cwd: ws.cwd,
        });
        expect(result).toHaveFailed();
    });

    it("`-d/--dry-run` escapes terminal control characters in the command", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    // OSC 52 clipboard write: ESC ] 52 ; c ; <data> BEL.
                    tasks: { osc: { exec: `echo "\x1b]52;c;c2VjcmV0\x07"` } },
                },
            },
        });

        const result = await runOmni(["run", "osc", "-d", "--force"], {
            cwd: ws.cwd,
        });

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("Executing task 'app#osc':");
        // The control bytes are rendered inert instead of reaching the
        // terminal, where an OSC 52 sequence could rewrite the clipboard.
        expect(result.stdout).toContain("\\u{1b}");
        expect(result.stdout).not.toContain("\x1b]52;c;c2VjcmV0");
        expect(result.stdout).not.toContain("\x07");
    });

    it("`-d/--dry-run` surfaces an invalid retry command", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        flaky: {
                            exec: "echo hi",
                            retry_exec: "echo 'unterminated",
                        },
                    },
                },
            },
        });

        // `--ignore-dependencies` plans the task directly with its
        // `retry_exec`, so the dry run must reject the invalid retry command.
        const result = await runOmni(
            ["run", "flaky", "-d", "--ignore-dependencies"],
            { cwd: ws.cwd },
        );

        expect(result).toHaveFailed();
        expect(result).toHaveStderrContaining("invalid shell command syntax");
    });
});

describe("+run-filters @e2e (meta filter)", () => {
    it("`-m/--meta` filters tasks by their meta configuration (CEL)", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        fast: {
                            exec: 'echo "FAST-RAN"',
                            meta: { tier: "fast" },
                        },
                        slow: {
                            exec: 'echo "SLOW-RAN"',
                            meta: { tier: "slow" },
                        },
                    },
                },
            },
        });

        const result = await runOmni(
            [
                "run",
                "fast",
                "slow",
                "-m",
                'tier == "fast"',
                "--output-logs=all",
            ],
            { cwd: ws.cwd },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("FAST-RAN");
        expect(result.stdout).not.toContain("SLOW-RAN");
    });
});

describe("+run-filters @perf (max concurrency)", () => {
    it("`-c/--max-concurrency` still runs every matched task", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                a: { name: "a", tasks: { build: { exec: "echo a" } } },
                b: { name: "b", tasks: { build: { exec: "echo b" } } },
                c: { name: "c", tasks: { build: { exec: "echo c" } } },
            },
        });

        const result = await runOmni(["run", "build", "-c", "1"], {
            cwd: ws.cwd,
        });

        expect(result).toHaveSucceeded();
        expect(result).toHaveStderrMatching(/Succeeded[^\n]*3/);
    });
});

describe("+run-filters @e2e (arg injection)", () => {
    it("`-a/--arg KEY=VALUE` injects args into the invoked command", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: { greet: { exec: 'echo "{{ args.greeting }}"' } },
                },
            },
        });

        const result = await runOmni(
            ["run", "greet", "-a", "greeting=hello-arg", "--output-logs=all"],
            { cwd: ws.cwd },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("hello-arg");
    });
});

describe("+run-filters @cli (arg parsing edge cases)", () => {
    // `parse_key_value` splits on the first `=`, strips one layer of matching
    // surrounding quotes, and errors when `=` is absent. The task echoes the
    // injected value wrapped in markers so an empty value is still observable.
    //
    // We use `node -e` instead of `echo` because some Windows installations of
    // Git Bash ship an echo.exe that strips single-quote characters from its
    // arguments (treating them as POSIX shell quoting delimiters even when
    // invoked directly).  Node.js passes arguments through verbatim on every
    // platform, making it a reliable cross-platform alternative here.
    function echoArgSpec(): WorkspaceSpec {
        return {
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        greet: {
                            exec: `node -e "console.log('<'+process.argv[1]+'>')" "{{ args.x }}"`,
                        },
                    },
                },
            },
        };
    }

    it("splits on the first `=`, keeping the remainder in the value", async () => {
        const ws = makeWorkspace(echoArgSpec());

        const result = await runOmni(
            ["run", "greet", "-a", "x=a=b=c", "--output-logs=all"],
            {
                cwd: ws.cwd,
            },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("<a=b=c>");
    });

    it("strips one layer of matching surrounding quotes", async () => {
        const ws = makeWorkspace(echoArgSpec());

        const dq = await runOmni(
            ["run", "greet", "-a", 'x="hello world"', "--output-logs=all"],
            {
                cwd: ws.cwd,
            },
        );
        expect(dq).toHaveSucceeded();
        expect(dq).toOutputContaining("<hello world>");

        const sq = await runOmni(
            ["run", "greet", "-a", "x='hello world'", "--output-logs=all"],
            {
                cwd: ws.cwd,
            },
        );
        expect(sq).toHaveSucceeded();
        expect(sq).toOutputContaining("<hello world>");
    });

    it("leaves mismatched/unbalanced quotes intact", async () => {
        const ws = makeWorkspace(echoArgSpec());

        // Only a *matching* surrounding pair is stripped; a lone leading quote
        // is preserved verbatim.
        const result = await runOmni(
            ["run", "greet", "-a", "x='only-leading", "--output-logs=all"],
            {
                cwd: ws.cwd,
            },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("<'only-leading>");
    });

    it("accepts an empty value", async () => {
        const ws = makeWorkspace(echoArgSpec());

        const result = await runOmni(
            ["run", "greet", "-a", "x=", "--output-logs=all"],
            {
                cwd: ws.cwd,
            },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("<>");
    });

    it("rejects a `-a` value with no `=` as a parse error", async () => {
        const ws = makeWorkspace(echoArgSpec());

        const result = await runOmni(["run", "greet", "-a", "noequals"], {
            cwd: ws.cwd,
        });

        expect(result).toHaveExitCode(2);
        expect(result).toHaveStderrContaining("no `=`");
    });

    it("injects multiple independent args from repeated `-a` flags", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        greet: {
                            exec: 'echo "{{ args.first }}+{{ args.second }}"',
                        },
                    },
                },
            },
        });

        const result = await runOmni(
            [
                "run",
                "greet",
                "-a",
                "first=one",
                "-a",
                "second=two",
                "--output-logs=all",
            ],
            { cwd: ws.cwd },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("one+two");
    });
});

describe("+run-filters @e2e (ui mode)", () => {
    it("`-u stream` runs and streams task output", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: { build: { exec: 'echo "UI-MARK"' } },
                },
            },
        });

        const result = await runOmni(
            ["run", "build", "-u", "stream", "--output-logs=all"],
            {
                cwd: ws.cwd,
            },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("UI-MARK");
    });

    it("`-u tui` is auto-downgraded to stream when stdout is not a TTY", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: { build: { exec: 'echo "UI-MARK"' } },
                },
            },
        });

        // Captured (non-TTY) stdout forces the Stream UI; the run still succeeds
        // and produces the task's output instead of hanging on a TUI.
        const result = await runOmni(
            ["run", "build", "-u", "tui", "--output-logs=all"],
            {
                cwd: ws.cwd,
            },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("UI-MARK");
    });
});

describe("+run-filters @output (result file)", () => {
    it("`--result` writes results, inferring the format from the extension", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: { name: "app", tasks: { build: { exec: "echo build" } } },
            },
        });

        const result = await runOmni(
            ["run", "build", "--result", "results.json"],
            { cwd: ws.cwd },
        );

        expect(result).toHaveSucceeded();
        expect(ws.exists("results.json")).toBe(true);
        const parsed = JSON.parse(ws.read("results.json"));
        expect(Array.isArray(parsed)).toBe(true);
        expect(parsed.length).toBeGreaterThanOrEqual(1);
    });

    it("`--result-format` overrides the inferred format", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: { name: "app", tasks: { build: { exec: "echo build" } } },
            },
        });

        const result = await runOmni(
            [
                "run",
                "build",
                "--result",
                "results.dat",
                "--result-format",
                "yaml",
            ],
            { cwd: ws.cwd },
        );

        expect(result).toHaveSucceeded();
        expect(ws.exists("results.dat")).toBe(true);
        // YAML sequence syntax, despite the `.dat` extension.
        expect(ws.read("results.dat")).toContain("- status: completed");
    });

    it("`--result` with an unknown extension and no `--result-format` errors", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: { name: "app", tasks: { build: { exec: "echo build" } } },
            },
        });

        const result = await runOmni(
            ["run", "build", "--result", "results.xyz"],
            { cwd: ws.cwd },
        );

        expect(result).toHaveFailed();
        expect(result).toHaveStderrContaining("unsupported extension");
    });
});

describe("+run-filters @e2e (retry overrides)", () => {
    function flakySpec(): WorkspaceSpec {
        return {
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        flaky: {
                            exec: "false",
                            retry: {
                                max_retries: 3,
                                strategy: "fixed",
                                base: "5ms",
                            },
                        },
                    },
                },
            },
        };
    }

    it("`-r/--retry` overrides the task's `retry.max_retries`", async () => {
        const ws = makeWorkspace(flakySpec());

        const result = await runOmni(
            ["run", "flaky", "-r", "0", "--no-cache"],
            { cwd: ws.cwd },
        );

        expect(result).toHaveFailed();
        // `-r 0` overrides `max_retries: 3`, so there are no retry attempts.
        const attempts = (
            result.stderr.match(/retrying( in \S+)?\.\.\./g) ?? []
        ).length;
        expect(attempts).toBe(0);
    });

    it("`-r/--retry` rejects an invalid spec", async () => {
        const ws = makeWorkspace(flakySpec());

        const result = await runOmni(
            ["run", "flaky", "-r", "3,base=notaduration"],
            {
                cwd: ws.cwd,
            },
        );

        expect(result).toHaveExitCode(2);
        expect(result).toHaveStderrContaining("invalid value");
    });
});

describe("+run-filters @e2e (combined filters)", () => {
    /** Three projects spread across two directories with distinct build markers. */
    function spreadSpec(): WorkspaceSpec {
        return {
            workspace: { projects: ["**"] },
            projects: {
                "svc/api": {
                    name: "api",
                    tasks: { build: { exec: 'echo "BUILD-API"' } },
                },
                "svc/web": {
                    name: "web",
                    tasks: { build: { exec: 'echo "BUILD-WEB"' } },
                },
                "tools/api": {
                    name: "api-tool",
                    tasks: { build: { exec: 'echo "BUILD-TOOL"' } },
                },
            },
        };
    }

    it("`-p` + `--dir` narrows to projects matching BOTH filters", async () => {
        const ws = makeWorkspace(spreadSpec());

        // `-p api*` alone matches api + api-tool; `--dir svc/**` alone matches
        // api + web. Their intersection is only `api`.
        const result = await runOmni(
            [
                "run",
                "build",
                "--project-pattern",
                "api*",
                "--dir",
                "svc/**",
                "--output-logs=all",
            ],
            { cwd: ws.cwd },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("BUILD-API");
        expect(result.stdout).not.toContain("BUILD-WEB");
        expect(result.stdout).not.toContain("BUILD-TOOL");
    });

    it("`-p` + `-m` applies the project and meta filters together", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        build: {
                            exec: 'echo "BUILD-APP"',
                            meta: { tier: "fast" },
                        },
                    },
                },
                other: {
                    name: "other",
                    tasks: {
                        build: {
                            exec: 'echo "BUILD-OTHER"',
                            meta: { tier: "fast" },
                        },
                    },
                },
            },
        });

        // Both projects satisfy the meta filter, but `-p app` narrows to one.
        const result = await runOmni(
            [
                "run",
                "build",
                "-p",
                "app",
                "-m",
                'tier == "fast"',
                "--output-logs=all",
            ],
            { cwd: ws.cwd },
        );

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("BUILD-APP");
        expect(result.stdout).not.toContain("BUILD-OTHER");
    });

    it("unions the matched projects across multiple `-p` and `--dir` globs", async () => {
        const ws = makeWorkspace(spreadSpec());

        const byProject = await runOmni(
            [
                "run",
                "build",
                "-p",
                "web",
                "-p",
                "api-tool",
                "--output-logs=all",
            ],
            { cwd: ws.cwd },
        );
        expect(byProject).toHaveSucceeded();
        expect(byProject).toOutputContaining("BUILD-WEB");
        expect(byProject).toOutputContaining("BUILD-TOOL");
        expect(byProject.stdout).not.toContain("BUILD-API");

        const byDir = await runOmni(
            [
                "run",
                "build",
                "--dir",
                "svc/**",
                "--dir",
                "tools/**",
                "--output-logs=all",
            ],
            { cwd: ws.cwd },
        );
        expect(byDir).toHaveSucceeded();
        expect(byDir).toOutputContaining("BUILD-API");
        expect(byDir).toOutputContaining("BUILD-WEB");
        expect(byDir).toOutputContaining("BUILD-TOOL");
    });

    it("a `--dir` glob matching nothing reports the missing task (non-zero)", async () => {
        const ws = makeWorkspace(distinctBuildsSpec());

        const result = await runOmni(
            ["run", "build", "--dir", "does-not-exist/**"],
            { cwd: ws.cwd },
        );

        expect(result).toHaveFailed();
        expect(result).toHaveStderrContaining("no task named `build`");
    });

    it("a pattern selector with a `--dir` glob matching nothing still reports no task to execute", async () => {
        const ws = makeWorkspace(distinctBuildsSpec());

        const result = await runOmni(
            ["run", "--task-pattern", "build", "--dir", "does-not-exist/**"],
            { cwd: ws.cwd },
        );

        expect(result).toHaveFailed();
        expect(result).toHaveStderrContaining("no task to execute");
    });
});

describe("+run-filters @perf (concurrency + dependencies)", () => {
    it("`-c 1` still honors dependency ordering", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        first: { exec: 'echo "STEP-FIRST"' },
                        second: {
                            exec: 'echo "STEP-SECOND"',
                            dependencies: ["first"],
                        },
                    },
                },
            },
        });

        const result = await runOmni(
            ["run", "second", "-c", "1", "--output-logs=all"],
            {
                cwd: ws.cwd,
            },
        );

        expect(result).toHaveSucceeded();
        // The dependency must complete before its dependent, regardless of the
        // single-slot concurrency limit.
        const firstIdx = result.stdout.indexOf("STEP-FIRST");
        const secondIdx = result.stdout.indexOf("STEP-SECOND");
        expect(firstIdx).toBeGreaterThanOrEqual(0);
        expect(secondIdx).toBeGreaterThan(firstIdx);
    });
});

describe("+run-filters @output (result + dry-run combination)", () => {
    it("`--result` + `--result-format` honor the format even under `--dry-run`", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        build: {
                            exec: `node -e "require('fs').writeFileSync('dry-ran.txt', 'DRY-MARK')"`,
                        },
                    },
                },
            },
        });

        const result = await runOmni(
            [
                "run",
                "build",
                "--dry-run",
                "--result",
                "results.dat",
                "--result-format",
                "yaml",
            ],
            { cwd: ws.cwd },
        );

        expect(result).toHaveSucceeded();
        // The task never executes, but the results file is still written in the
        // requested format regardless of the `.dat` extension.
        expect(ws.exists("app/dry-ran.txt")).toBe(false);
        expect(ws.exists("results.dat")).toBe(true);
        expect(ws.read("results.dat")).toContain("status:");
    });
});

describe("+run-filters @output (ui downgrade)", () => {
    it("`-u tui` + non-TTY + `--dry-run` downgrades to stream and prints the plan", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        build: {
                            exec: `node -e "require('fs').writeFileSync('dry-ran.txt', 'PLAN-MARK')"`,
                        },
                    },
                },
            },
        });

        // Captured (non-TTY) stdout forces Stream UI; combined with dry-run the
        // plan is printed rather than hanging on a TUI.
        const result = await runOmni(["run", "build", "-u", "tui", "-d"], {
            cwd: ws.cwd,
        });

        expect(result).toHaveSucceeded();
        expect(result).toOutputContaining("Executing task 'app#build'");
        expect(ws.exists("app/dry-ran.txt")).toBe(false);
    });
});

describe("+run-filters @output (execution summary)", () => {
    it("reports success / errored / skipped counts", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: {
                    name: "app",
                    tasks: {
                        ok: { exec: "echo ok" },
                        bad: { exec: "false" },
                        dependent: { exec: "echo dep", dependencies: ["bad"] },
                    },
                },
            },
        });

        const result = await runOmni(["run", "ok", "bad", "dependent"], {
            cwd: ws.cwd,
        });

        expect(result).toHaveFailed();
        expect(result).toHaveStderrMatching(/Succeeded[^\n]*1/);
        expect(result).toHaveStderrMatching(/Failed[^\n]*1/);
        expect(result).toHaveStderrMatching(/Skipped[^\n]*1/);
    });

    it("counts results served from the cache", async () => {
        const ws = makeWorkspace({
            workspace: { projects: ["**"] },
            projects: {
                app: { name: "app", tasks: { build: { exec: "echo build" } } },
            },
        });

        const first = await runOmni(["run", "build"], { cwd: ws.cwd });
        expect(first.stdout).not.toContain("Cache hits");

        const second = await runOmni(["run", "build"], { cwd: ws.cwd });
        expect(second).toHaveSucceeded();
        expect(second).toHaveStderrContaining("Cache hits");
    });
});
