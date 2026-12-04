#!/usr/bin/env python3
"""Validate the RFC 0024 P01 contract fixtures.

Dependency-free Python 3. Run from anywhere:

    python3 docs/rfc/0024-tiered-project-discovery-plugins/contract/fixtures/validate.py

What this checks
----------------
1. Envelope: every fixture is a JSON object with `id`, `title`, `input`,
   `expected`, `rfc_excerpt`, `rationale`, `check`, `executable`.
2. Coverage: the H fixtures are exactly H01..H25, the JavaScript fixtures are
   exactly JS01..JS12, the Cargo fixtures are exactly CG01..CG10; ids are unique
   and match their directory.
3. Mechanical invariants: each `check` kind in `MECHANICAL` is *computed* from
   the fixture's `input` and compared with `expected`. Kinds in `DOCUMENTED` are
   classified cases only (prose + exact expected classification); the harness
   does not pretend to execute them.
4. Markers: `<!-- p01-fixtures: ... -->` and `<!-- p01-artifacts: ... -->`
   markers in the edited RFC files resolve to existing fixtures/artifacts, and
   each fixture's `executable` flag matches the marker's claim. Every fixture id
   must be referenced by at least one marker.
5. Links: relative Markdown links in the contract tree and in the edited RFC
   files resolve to existing paths.

This is a *fixture* validator, not a host implementation. Every computed rule
below restates a rule stated in the RFC; see `contract/README.md` for the
normative/documented split and `contract/project-discovery-v0.md` for citations.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path
from urllib.parse import unquote

FIXTURES = Path(__file__).resolve().parent
CONTRACT = FIXTURES.parent
RFC_DIR = CONTRACT.parent
REPO = RFC_DIR.parents[2]

# --- Families ---------------------------------------------------------------

FAMILIES = {
    "h": {
        "dir": FIXTURES / "h",
        "prefix": "H",
        "ids": [f"H{i:02d}" for i in range(1, 26)],
    },
    "javascript": {
        "dir": FIXTURES / "javascript",
        "prefix": "JS",
        "ids": [f"JS{i:02d}" for i in range(1, 13)],
    },
    "cargo": {
        "dir": FIXTURES / "cargo",
        "prefix": "CG",
        "ids": [f"CG{i:02d}" for i in range(1, 11)],
    },
}

ENVELOPE_KEYS = (
    "id",
    "title",
    "input",
    "expected",
    "rfc_excerpt",
    "rationale",
    "check",
    "executable",
)

# Files whose `p01-*` markers and relative links are checked.
MARKER_FILES = (
    RFC_DIR / "018.00-readiness-and-open-decisions.md",
    RFC_DIR / "006.04-hook-and-claim-schemas.md",
    RFC_DIR / "004.01-native-ecosystem-adapters.md",
)

errors: list[str] = []
notes: list[str] = []


def fail(message: str) -> None:
    errors.append(message)


# --- Small shared helpers ---------------------------------------------------


class CheckError(Exception):
    """A mechanical expectation did not hold."""


class Rejected(Exception):
    """A rejection the RFC requires; carries the classification/reason."""

    def __init__(self, classification: str, reason: str | None = None) -> None:
        self.classification = classification
        self.reason = reason
        super().__init__(classification + (f":{reason}" if reason else ""))


MAX_PATH_BYTES_DEFAULT = 4096

# A relative path may not begin with a drive letter (`C:`) or a URI scheme
# (`file:`, `node:`, `https:`) — §6.4 "Paths".
PREFIX_DRIVE = re.compile(r"^[A-Za-z]:")
PREFIX_SCHEME = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:")


def reject_forbidden_prefix(value: str) -> None:
    """No drive or scheme prefix on a relative identity. Raises Rejected."""
    if PREFIX_DRIVE.match(value):
        raise Rejected("invalid_output", "drive_prefix")
    if PREFIX_SCHEME.match(value):
        raise Rejected("invalid_output", "scheme_prefix")


def is_normalized_workspace_path(value: str, max_path_bytes: int) -> None:
    """`WorkspacePath` grammar from §6.4 "Path normalization". Raises Rejected."""
    if not isinstance(value, str):
        raise Rejected("invalid_output", "not_a_string")
    if value == "":
        raise Rejected("invalid_output", "empty")
    if "\x00" in value:
        raise Rejected("invalid_output", "nul")
    if "\\" in value:
        raise Rejected("invalid_output", "backslash")
    if len(value.encode("utf-8")) > max_path_bytes:
        raise Rejected("invalid_output", "max_path_bytes")
    if value == ".":
        return
    reject_forbidden_prefix(value)
    if value.startswith("/"):
        raise Rejected("invalid_output", "leading_separator")
    if value.endswith("/"):
        raise Rejected("invalid_output", "trailing_separator")
    for segment in value.split("/"):
        if segment == "":
            raise Rejected("invalid_output", "empty_segment")
        if segment == ".":
            raise Rejected("invalid_output", "dot_segment")
        if segment == "..":
            raise Rejected("invalid_output", "parent_segment")


def normalize_declared_relative(value: str) -> str:
    """`DeclaredRelativePath` grammar from §6.4. Raises Rejected."""
    if not isinstance(value, str) or value == "":
        raise Rejected("invalid_output", "empty")
    if "\x00" in value:
        raise Rejected("invalid_output", "nul")
    if "\\" in value:
        raise Rejected("invalid_output", "backslash")
    if value.startswith("/"):
        raise Rejected("invalid_output", "leading_separator")
    reject_forbidden_prefix(value)
    kept = [s for s in value.split("/") if s not in ("", ".")]
    normalized = "/".join(kept) if kept else "."
    # Removing `.`/empty components can expose a prefix that was not first
    # before normalization (`./C:/shared` -> `C:/shared`).
    reject_forbidden_prefix(normalized)
    return normalized


def lexical_relative(native: str, workspace_root: str) -> str:
    """Convert a native path to a workspace-relative identity, or raise Rejected.

    Lexical containment only: the RFC requires verified containment before a
    platform prefix is removed, so this models the *accept* side of H06.
    """
    native_norm = native.replace("\\", "/")
    root_norm = workspace_root.replace("\\", "/").rstrip("/")
    if native_norm == root_norm:
        return "."
    prefix = root_norm + "/"
    if not native_norm.startswith(prefix):
        raise Rejected("invalid_output", "escapes_root")
    suffix = native_norm[len(prefix) :]
    is_normalized_workspace_path(suffix, MAX_PATH_BYTES_DEFAULT)
    return suffix


# --- Mechanical checks ------------------------------------------------------


def check_workspace_path(fixture: dict) -> None:
    data = fixture["input"]
    expected = fixture["expected"]
    max_bytes = data.get("max_path_bytes", MAX_PATH_BYTES_DEFAULT)
    got = []
    for case in data["cases"]:
        if case.get("kind", "workspace_path") == "workspace_path":
            try:
                is_normalized_workspace_path(case["value"], max_bytes)
                result = {"accept": True, "normalized": case["value"]}
            except Rejected as rej:
                result = {"accept": False, "reason": rej.reason}
        else:
            try:
                result = {
                    "accept": True,
                    "normalized": lexical_relative(
                        case["native"], case.get("workspace_root", data["workspace_root"])
                    ),
                }
            except Rejected as rej:
                result = {"accept": False, "reason": rej.reason}
        got.append(result)
    want = [
        {"accept": c["accept"], **({"normalized": c["normalized"]} if c["accept"] else {"reason": c.get("reason")})}
        for c in expected["cases"]
    ]
    if got != want:
        raise CheckError(f"path classification mismatch\n  got  {got}\n  want {want}")


def check_declared_relative_path(fixture: dict) -> None:
    data = fixture["input"]
    expected = fixture["expected"]
    got = []
    for case in data["cases"]:
        try:
            got.append({"accept": True, "normalized": normalize_declared_relative(case["value"])})
        except Rejected as rej:
            got.append({"accept": False, "reason": rej.reason})
    want = [
        {"accept": c["accept"], **({"normalized": c["normalized"]} if c["accept"] else {"reason": c.get("reason")})}
        for c in expected["cases"]
    ]
    if got != want:
        raise CheckError(f"declared-relative mismatch\n  got  {got}\n  want {want}")
    if expected.get("read_granted") is not False:
        raise CheckError("a declaration-relative path never grants a read")


INFER_RESULT_KEYS = {"root", "outcome", "state", "claims", "notices"}


def classify_inference_result(result: dict) -> tuple[str, str | None]:
    extra = set(result) - INFER_RESULT_KEYS
    if extra:
        return "invalid_output", "unknown_field"
    outcome = result.get("outcome")
    if not isinstance(outcome, dict):
        return "invalid_output", "untagged_outcome"
    tags = set(outcome)
    if tags == {"accepted"}:
        payload = outcome["accepted"]
        if not isinstance(payload, dict):
            return "invalid_output", "accepted_not_object"
        if set(payload) != {"project"}:
            return "invalid_output", "accepted_keys"
        return "valid", None
    if tags == {"declined"}:
        payload = outcome["declined"]
        if not isinstance(payload, dict):
            return "invalid_output", "declined_not_object"
        if payload:
            return "invalid_output", "declined_payload"
        return "valid", None
    if len(tags) > 1:
        return "invalid_output", "two_outcome_tags"
    return "invalid_output", "untagged_outcome"


def check_inference_outcome(fixture: dict) -> None:
    got = []
    for case in fixture["input"]["cases"]:
        classification, reason = classify_inference_result(case["result"])
        got.append({"classification": classification, "reason": reason})
    want = [
        {"classification": c["classification"], "reason": c.get("reason")}
        for c in fixture["expected"]["cases"]
    ]
    if got != want:
        raise CheckError(f"outcome classification mismatch\n  got  {got}\n  want {want}")


def check_root_coverage(fixture: dict) -> None:
    got = []
    for case in fixture["input"]["cases"]:
        assigned = list(case["assigned_roots"])
        results = list(case["results"])
        if len(results) != len(set(results)):
            got.append({"classification": "invalid_output", "reason": "duplicate"})
        elif set(results) - set(assigned):
            got.append({"classification": "invalid_output", "reason": "unassigned"})
        elif set(assigned) - set(results):
            got.append({"classification": "invalid_output", "reason": "missing"})
        elif len(results) != len(assigned):
            got.append({"classification": "invalid_output", "reason": "coverage"})
        else:
            got.append({"classification": "valid", "reason": None})
    want = [
        {"classification": c["classification"], "reason": c.get("reason")}
        for c in fixture["expected"]["cases"]
    ]
    if got != want:
        raise CheckError(f"root coverage mismatch\n  got  {got}\n  want {want}")


def check_closed_record(fixture: dict) -> None:
    data = fixture["input"]
    allowed = set(data["allowed_fields"])
    dynamic = set(data.get("dynamic_fields", []))
    aliases = dict(data.get("aliases", {}))
    got = []
    for case in data["cases"]:
        present = list(case["present"])
        unknown = [f for f in present if f not in allowed and f not in dynamic]
        if unknown:
            got.append({"classification": "invalid_output", "reason": "unknown_field"})
            continue
        canonical: dict[str, int] = {}
        duplicate = False
        for field in present:
            name = aliases.get(field, field)
            canonical[name] = canonical.get(name, 0) + 1
            if canonical[name] > 1:
                duplicate = True
        if duplicate:
            got.append({"classification": "invalid_output", "reason": "duplicate_alias"})
            continue
        got.append({"classification": "valid", "reason": None})
    want = [
        {"classification": c["classification"], "reason": c.get("reason")}
        for c in fixture["expected"]["cases"]
    ]
    if got != want:
        raise CheckError(f"closed-record mismatch\n  got  {got}\n  want {want}")


def check_claim_view_isolation(fixture: dict) -> None:
    got = []
    for case in fixture["input"]["cases"]:
        authorized = set(case["authorized"])
        # A `self` view during inference exposes only stage-start committed data.
        visible = [c for c in case["stage_start_committed"] if c in authorized]
        current = [c for c in case["current_batch_publications"] if c in visible]
        got.append({"visible": visible, "current_batch_visible": current})
    want = fixture["expected"]["cases"]
    if got != want:
        raise CheckError(f"claim view isolation mismatch\n  got  {got}\n  want {want}")


QUERY_PAGE_LIMIT_MAX = 100  # fixture-local limit; production value is a candidate
PACKAGE_MANAGER_DECLARATION = re.compile(r"^(npm|yarn|pnpm|bun)@[^\s]+$")


def classify_query(case: dict) -> str:
    """Query/cursor classification from §6.4 "Claim and catalog queries"."""
    limit = case.get("page_limit")
    if limit is not None and (limit < 1 or limit > case.get("max_page_size", QUERY_PAGE_LIMIT_MAX)):
        return "invalid_query"
    if case.get("unknown_selector") or case.get("unknown_selector_kind"):
        return "invalid_query"
    if case.get("malformed_scope"):
        return "invalid_query"
    if case.get("selector_conflict"):
        return "invalid_query"
    if not case.get("type_supported", True):
        return "invalid_query"
    cursor = case.get("cursor")
    if cursor is not None and cursor != case.get("cursor_binding"):
        return "invalid_cursor"
    if case.get("api") == "observe" and not case.get("subject_authorized", True):
        return "claim_access_denied"
    if case.get("scope", {}).get("kind") == "slot" and not case.get("slot_bound", True):
        return "claim_access_denied"
    if case.get("scope", {}).get("kind") == "slot" and not case.get("read_claims", True):
        return "claim_access_denied"
    if case.get("api", "claims.query") == "claims.query" and not case.get("type_declared", True):
        return "claim_access_denied"
    if case.get("scope", {}).get("kind", "all") == "all" and case.get("authorized_views", 1) == 0:
        return "claim_access_denied"
    return "ok"


def check_query_classification(fixture: dict) -> None:
    got = [classify_query(case) for case in fixture["input"]["cases"]]
    want = [c["classification"] for c in fixture["expected"]["cases"]]
    if got != want:
        raise CheckError(f"query classification mismatch\n  got  {got}\n  want {want}")


def sort_key(row: dict, order_by: list[str]) -> tuple:
    values = []
    for field in order_by:
        value = row["payload"].get(field)
        # Absent optional values sort before present ones (§6.4).
        values.append((0, "") if value is None else (1, str(value)))
    return tuple(values)


def check_claim_ownership(fixture: dict) -> None:
    data = fixture["input"]
    expected = fixture["expected"]
    bindings = data["bindings"]
    querying = data["querying_activation"]
    order_by = data["order_by"]

    rows: list[dict] = []
    seen: set[tuple] = set()
    identities: dict[tuple, set] = {}
    for claim in data["claims"]:
        owner = (claim["publisher_activation"], claim["publisher_root"])
        payload = claim["payload"]
        fingerprint = (owner, json.dumps(payload, sort_keys=True))
        if payload.get("type") == "package-identity":
            key = (owner, payload["package_system"], payload["project_root"])
            named = (payload.get("name"), payload.get("version"))
            identities.setdefault(key, set()).add(named)
            if len(identities[key]) > 1:
                if expected.get("error") != "invalid_output":
                    raise CheckError(
                        f"conflicting package-identity from one publisher at {key} "
                        "must be invalid_output"
                    )
                return
        if fingerprint in seen:
            continue  # exact duplicates from one publisher coalesce
        seen.add(fingerprint)
        if payload.get("type") != data["claim_type"]:
            continue
        rows.append(claim)

    def render_all_view(claim: dict) -> str:
        activation = claim["publisher_activation"]
        if activation == querying:
            return "self"
        slots = sorted(
            slot for slot, producer in bindings.items() if producer == activation
        )
        if not slots:
            raise CheckError(f"no authorized view for publisher activation {activation}")
        return slots[0]

    def render_scope(claims: list[dict], scope: dict) -> list[dict]:
        kind = scope.get("kind", "all")
        if kind == "slot":
            # An explicitly slot-scoped query selects the producer through that
            # binding and renders that slot, not the smallest authorized one.
            slot = scope["slot"]
            producer = bindings.get(slot)
            if producer is None:
                raise CheckError(f"slot {slot!r} is not bound to a producer")
            return [
                {"view": slot, "root": c["publisher_root"], "payload": c["payload"]}
                for c in claims
                if c["publisher_activation"] == producer
            ]
        if kind == "self":
            return [
                {"view": "self", "root": c["publisher_root"], "payload": c["payload"]}
                for c in claims
                if c["publisher_activation"] == querying
            ]
        return [
            {
                "view": render_all_view(c),
                "root": c["publisher_root"],
                "payload": c["payload"],
            }
            for c in claims
        ]

    def ordered(rows: list[dict]) -> list[dict]:
        view_rank = lambda v: (0, "") if v == "self" else (1, v)
        return sorted(
            rows, key=lambda row: (sort_key(row, order_by), view_rank(row["view"]), row["root"])
        )

    scope = data.get("scope", {"kind": "all"})
    got = ordered(render_scope(rows, scope))
    want = expected["rows"]
    if len(got) != len(want):
        raise CheckError(f"row count {len(got)} != expected {len(want)}\n  got {got}")
    for got_row, want_row in zip(got, want):
        if got_row["view"] != want_row["view"] or got_row["root"] != want_row["root"]:
            raise CheckError(f"row mismatch\n  got  {got}\n  want {want}")
        if got_row["payload"] != want_row["payload"]:
            raise CheckError(f"payload mismatch at {want_row['root']}")
    if "slot_scoped" in expected:
        scoped = expected["slot_scoped"]
        scoped_rows = ordered(render_scope(rows, {"kind": "slot", "slot": scoped["slot"]}))
        if scoped_rows != scoped["rows"]:
            raise CheckError(
                f"slot-scoped rows mismatch for {scoped['slot']!r}\n"
                f"  got  {scoped_rows}\n  want {scoped['rows']}"
            )
    if "local_edge_inferred" in expected:
        roots = {row["root"] for row in got}
        local_edge = bool(data.get("resolution_confirmed")) and len(roots) == 1
        if local_edge != expected["local_edge_inferred"]:
            raise CheckError(
                f"local edge {local_edge} != expected {expected['local_edge_inferred']}"
            )


def check_paging(fixture: dict) -> None:
    got = []
    for case in fixture["input"]["cases"]:
        cap = case["page_byte_cap"]
        limit = case["limit"]
        used = 0
        count = 0
        remaining = list(case["items"])
        while remaining and count < limit:
            size = remaining[0]["size"]
            if used + size > cap:
                break
            used += size
            count += 1
            remaining.pop(0)
        if count == 0 and remaining:
            got.append({"count": 0, "next": False, "error": "limit_exceeded"})
        else:
            got.append({"count": count, "next": bool(remaining), "error": None})
    want = fixture["expected"]["cases"]
    if got != want:
        raise CheckError(f"paging arithmetic mismatch\n  got  {got}\n  want {want}")
    for page in got:
        if page["next"] and page["count"] < 1:
            raise CheckError("a non-final page must make progress")


def check_split_classification(fixture: dict) -> None:
    got_split = []
    got_partial = []
    for case in fixture["input"]["cases"]:
        report = case["report"]
        got_split.append(
            report.get("source") == "host"
            and report.get("kind") == "aggregate_transport_overflow"
        )
        # No attempt publishes partial data, split or not (§6.4 Errors).
        got_partial.append(False)
    if got_split != fixture["expected"]["split_permitted"]:
        raise CheckError(f"split classification {got_split} != {fixture['expected']['split_permitted']}")
    if got_partial != fixture["expected"]["publishes_partial"]:
        raise CheckError("no attempt may publish partial data")


PACKAGE_SYSTEM_EXTENSION = re.compile(
    r"^@[A-Za-z0-9._-]+/[A-Za-z0-9._-]+(?::[a-z0-9._-]+)?$"
)


def classify_package_system(case: dict) -> str:
    """Core ids or namespaced extensions; bare unknown values are rejected."""
    value = case["value"]
    if value in {"npm", "cargo"}:
        return "valid"
    if PACKAGE_SYSTEM_EXTENSION.fullmatch(value):
        return "valid"
    return "invalid"


def check_package_system(fixture: dict) -> None:
    got = [
        {"classification": classify_package_system(case)}
        for case in fixture["input"]["cases"]
    ]
    want = fixture["expected"]["cases"]
    if got != want:
        raise CheckError(f"package-system mismatch\n  got  {got}\n  want {want}")


def classify_tracked_read(case: dict) -> str:
    """Tracked-read classification from §6.4 "Tracked reads and expected absence"."""
    if case.get("phase") == "revalidate":
        if case.get("previous") == "missing" and case.get("exists"):
            return "created"
        if case.get("changed"):
            return "modified"
        return "unchanged"
    if not case.get("authorized", True):
        return "read_denied"
    if case.get("kind") in {"fifo", "device", "socket", "dir"}:
        return "input_unavailable"
    if case.get("unreadable"):
        return "input_unavailable"
    budget = case.get("budget_remaining")
    if budget is not None and case.get("bytes", 0) > budget:
        return "limit_exceeded"
    if not case.get("exists", True):
        return "missing"
    return "found"


def check_tracked_read(fixture: dict) -> None:
    got = [classify_tracked_read(case) for case in fixture["input"]["cases"]]
    want = [c["classification"] for c in fixture["expected"]["cases"]]
    if got != want:
        raise CheckError(f"tracked-read classification mismatch\n  got  {got}\n  want {want}")
    if "reuse_valid_after" in fixture["expected"]:
        # Positive and negative observations are tracked evidence: creation,
        # deletion or content change invalidates reuse (§6.4).
        reuse = [classification == "unchanged" for classification in got]
        if reuse != fixture["expected"]["reuse_valid_after"]:
            raise CheckError(
                f"cache reuse classification {reuse} != {fixture['expected']['reuse_valid_after']}"
            )


MECHANICAL = {
    "workspace_path": check_workspace_path,
    "declared_relative_path": check_declared_relative_path,
    "inference_outcome": check_inference_outcome,
    "root_coverage": check_root_coverage,
    "closed_record": check_closed_record,
    "claim_view_isolation": check_claim_view_isolation,
    "query_classification": check_query_classification,
    "claim_ownership": check_claim_ownership,
    "paging": check_paging,
    "split_classification": check_split_classification,
    "tracked_read": check_tracked_read,
    "package_system": check_package_system,
    "manager_precedence": None,  # filled in below
    "dependency_kind_policy": None,
    "partial_workspace": None,
    "literal_argv": None,
}

DOCUMENTED = {
    "documented_semantics": "classified expectation only; the host behavior is not executed here",
}


# --- Adapter mechanical checks ---------------------------------------------


def check_manager_precedence(fixture: dict) -> None:
    """§4.3 manager precedence for `@omni/javascript`."""
    got = []
    for case in fixture["input"]["cases"]:
        managers = set(case.get("lockfile_managers", []))
        declaration = case.get("package_manager_field")
        explicit = case.get("explicit_option")
        if explicit:
            got.append({"manager": explicit})
        elif declaration:
            # Corepack form: `<manager>@<version>`. A declaration that is not in
            # that form is an unsupported selected declaration, not a fallback.
            match = PACKAGE_MANAGER_DECLARATION.match(declaration)
            if match:
                got.append({"manager": match.group(1)})
            else:
                got.append({"manager": None, "error": "invalid_declaration"})
        elif len(managers) == 1:
            got.append({"manager": next(iter(managers))})
        elif len(managers) > 1:
            got.append({"manager": None, "error": "ambiguous_manager"})
        else:
            got.append({"manager": "npm"})
    want = fixture["expected"]["cases"]
    if got != want:
        raise CheckError(f"manager precedence mismatch\n  got  {got}\n  want {want}")


def check_dependency_kind_policy(fixture: dict) -> None:
    """Dependency-kind → edge/claim/notice tables from §4.3."""
    system = fixture["input"]["package_system"]
    got = []
    for case in fixture["input"]["cases"]:
        kinds = set(case["kinds"])
        resolution = case.get("resolution")
        workspace_local = resolution == "workspace"
        if system == "cargo":
            included = bool(kinds & {"normal", "build"})
        elif kinds == {"peerDependencies"}:
            # A peer edge needs concrete workspace-local supplier evidence.
            included = bool(case.get("peer_supplier_evidence"))
        else:
            included = bool(
                kinds & {"dependencies", "devDependencies", "optionalDependencies"}
            )
        edge = included and workspace_local and case.get("target_selected", True)
        # Every classified declaration keeps its package-dependency claim,
        # external or unresolved included; only an admissible workspace-local
        # relationship may also become a project edge.
        claim = resolution is not None
        # A retained local relationship that cannot be an edge surfaces a
        # bounded notice; an unresolved relationship always does. A confirmed
        # external relationship is expected and gets no notice.
        notice = resolution == "unresolved" or (workspace_local and not edge)
        got.append({"edge": edge, "claim": claim, "notice": notice})
    want = fixture["expected"]["cases"]
    if got != want:
        raise CheckError(f"dependency-kind policy mismatch\n  got  {got}\n  want {want}")


def check_partial_workspace(fixture: dict) -> None:
    """Partial-workspace edge/claim/notice rule from §4.3."""
    got = []
    for case in fixture["input"]["cases"]:
        selected = set(case["selected_projects"])
        deps = case["confirmed_local_dependencies"]
        edges = [d for d in deps if d in selected]
        retained = [d for d in deps if d not in selected]
        got.append(
            {
                "edges": edges,
                "retained_claims": retained,
                "notice": bool(retained),
                "invalid_project_edge": False,
            }
        )
    want = fixture["expected"]["cases"]
    if got != want:
        raise CheckError(f"partial-workspace mismatch\n  got  {got}\n  want {want}")


def check_literal_argv(fixture: dict) -> None:
    """Every ecosystem-derived operand is a single `literal` operand object."""
    got = []
    for case in fixture["input"]["cases"]:
        operands = case["argv"]
        ok = all(
            isinstance(op, dict) and set(op) == {"literal"} and isinstance(op["literal"], str)
            for op in operands
        )
        got.append({"classification": "valid" if ok else "invalid_output"})
    want = fixture["expected"]["cases"]
    if got != want:
        raise CheckError(f"literal argv mismatch\n  got  {got}\n  want {want}")


MECHANICAL["manager_precedence"] = check_manager_precedence
MECHANICAL["dependency_kind_policy"] = check_dependency_kind_policy
MECHANICAL["partial_workspace"] = check_partial_workspace
MECHANICAL["literal_argv"] = check_literal_argv


# --- Fixture loading --------------------------------------------------------


def load_family(name: str) -> list[dict]:
    spec = FAMILIES[name]
    directory: Path = spec["dir"]
    prefix: str = spec["prefix"]
    expected_ids: list[str] = spec["ids"]
    fixtures: list[dict] = []
    if not directory.is_dir():
        fail(f"{name}: fixture directory missing: {directory}")
        return fixtures
    seen: dict[str, Path] = {}
    for path in sorted(directory.glob("*.json")):
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except json.JSONDecodeError as exc:
            fail(f"{path.relative_to(RFC_DIR)}: invalid JSON: {exc}")
            continue
        if not isinstance(data, dict):
            fail(f"{path.relative_to(RFC_DIR)}: fixture must be a JSON object")
            continue
        missing = [k for k in ENVELOPE_KEYS if k not in data]
        if missing:
            fail(f"{path.relative_to(RFC_DIR)}: missing envelope keys {missing}")
            continue
        fixture_id = data["id"]
        if not isinstance(fixture_id, str) or not fixture_id.startswith(prefix):
            fail(f"{path.relative_to(RFC_DIR)}: id {fixture_id!r} must start with {prefix!r}")
            continue
        if fixture_id in seen:
            fail(f"{path.relative_to(RFC_DIR)}: duplicate id {fixture_id}")
            continue
        seen[fixture_id] = path
        for field in ("title", "rfc_excerpt", "rationale"):
            if not isinstance(data[field], str) or not data[field].strip():
                fail(f"{path.relative_to(RFC_DIR)}: {field} must be a non-empty string")
        if not isinstance(data["executable"], bool):
            fail(f"{path.relative_to(RFC_DIR)}: executable must be a boolean")
        if not isinstance(data["input"], dict) or not data["input"]:
            fail(f"{path.relative_to(RFC_DIR)}: input must be a non-empty object")
        if not isinstance(data["expected"], dict) or not data["expected"]:
            fail(f"{path.relative_to(RFC_DIR)}: expected must be a non-empty object")
        data["_path"] = path
        data["_family"] = name
        fixtures.append(data)
    found = sorted(seen)
    missing_ids = [i for i in expected_ids if i not in found]
    extra_ids = [i for i in found if i not in expected_ids]
    if missing_ids:
        fail(f"{name}: missing fixture ids {missing_ids}")
    if extra_ids:
        fail(f"{name}: unexpected fixture ids {extra_ids}")
    return fixtures


def run_checks(fixtures: list[dict]) -> None:
    executed = 0
    documented = 0
    for fixture in fixtures:
        where = fixture["_path"].relative_to(RFC_DIR)
        kind = fixture["check"]
        if kind in DOCUMENTED:
            if fixture["executable"] is not False:
                fail(f"{where}: a {kind} fixture cannot claim executable: true")
            if not any(k in fixture["expected"] for k in ("classification", "outcome", "cases")):
                fail(f"{where}: a documented fixture must state the exact expected classification")
            documented += 1
            continue
        check = MECHANICAL.get(kind)
        if check is None:
            fail(f"{where}: unknown check kind {kind!r}")
            continue
        if fixture["executable"] is not True:
            fail(f"{where}: check {kind!r} is mechanical and must be executable: true")
            continue
        try:
            check(fixture)
        except CheckError as exc:
            fail(f"{where}: {exc}")
            continue
        executed += 1
    notes.append(f"mechanical checks executed: {executed}; documented only: {documented}")


# --- §6.4 excerpt fidelity --------------------------------------------------

SECTION_64 = RFC_DIR / "006.04-hook-and-claim-schemas.md"
H_TABLE_ROW = re.compile(r"^\|\s*(H\d{2})\s*\|(.*)\|(.*)\|\s*$")


def run_excerpt_fidelity(fixtures: list[dict]) -> None:
    """Each H fixture must quote its §6.4 table row verbatim.

    The excerpt is the audit handle for the fixture: if the RFC row changes, the
    fixture must change with it. Exact match, no normalisation.
    """
    if not SECTION_64.is_file():
        fail(f"excerpt fidelity: missing {SECTION_64.relative_to(REPO)}")
        return
    rows: dict[str, tuple[str, str]] = {}
    for line in SECTION_64.read_text(encoding="utf-8").splitlines():
        match = H_TABLE_ROW.match(line)
        if match:
            rows[match.group(1)] = (match.group(2).strip(), match.group(3).strip())
    checked = 0
    for fixture in fixtures:
        if fixture["_family"] != "h":
            continue
        row = rows.get(fixture["id"])
        if row is None:
            fail(f"{fixture['id']}: no matching §6.4 conformance-case row")
            continue
        parts = [part.strip() for part in fixture["rfc_excerpt"].split("|")]
        if parts != [fixture["id"], row[0], row[1]]:
            fail(
                f"{fixture['id']}: rfc_excerpt is not the §6.4 row verbatim "
                "(id | input/operation | expected)"
            )
        else:
            checked += 1
    notes.append(f"§6.4 excerpts verified verbatim: {checked}")


# --- Markers ----------------------------------------------------------------

FIXTURE_MARKER = re.compile(r"<!--\s*p01-fixtures:\s*(.*?)\s*-->", re.S)
ARTIFACT_MARKER = re.compile(r"<!--\s*p01-artifacts:\s*(.*?)\s*-->", re.S)


def parse_fixture_marker(body: str) -> list[tuple[str, str]]:
    entries: list[tuple[str, str]] = []
    for chunk in body.split(";"):
        chunk = chunk.strip()
        if not chunk:
            continue
        match = re.fullmatch(r"([A-Za-z0-9,\s]+?)\s*\((executable|documented)\)", chunk)
        if not match:
            fail(f"marker: cannot parse chunk {chunk!r}")
            continue
        kind = match.group(2)
        for fixture_id in match.group(1).split(","):
            fixture_id = fixture_id.strip()
            if fixture_id:
                entries.append((fixture_id, kind))
    return entries


def run_markers(fixtures: list[dict]) -> None:
    by_id = {f["id"]: f for f in fixtures}
    referenced: set[str] = set()
    for path in MARKER_FILES:
        if not path.is_file():
            fail(f"marker file missing: {path}")
            continue
        text = path.read_text(encoding="utf-8")
        where = path.relative_to(RFC_DIR)
        for body in FIXTURE_MARKER.findall(text):
            for fixture_id, kind in parse_fixture_marker(body):
                fixture = by_id.get(fixture_id)
                if fixture is None:
                    fail(f"{where}: marker references unknown fixture {fixture_id}")
                    continue
                referenced.add(fixture_id)
                if (kind == "executable") != fixture["executable"]:
                    fail(
                        f"{where}: marker claims {fixture_id} is {kind}, "
                        f"but the fixture sets executable: {fixture['executable']}"
                    )
        for body in ARTIFACT_MARKER.findall(text):
            for artifact in body.split(";"):
                artifact = artifact.strip()
                if not artifact:
                    continue
                if not (RFC_DIR / artifact).exists():
                    fail(f"{where}: artifact marker references missing path {artifact}")
    for fixture in fixtures:
        if fixture["id"] not in referenced:
            fail(f"{fixture['id']}: fixture id is not referenced by any p01-fixtures marker")
    notes.append(f"fixture ids referenced by markers: {len(referenced)}")


# --- Links ------------------------------------------------------------------


LINK = re.compile(r"(?<!!)\[[^\]]*\]\(([^)\s]+)(?:\s+\"[^\"]*\")?\)")
SCHEME = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:")


def strip_fences(text: str) -> str:
    out = []
    fenced = False
    for line in text.splitlines():
        if line.lstrip().startswith("```"):
            fenced = not fenced
            continue
        if not fenced:
            out.append(line)
    return "\n".join(out)


def check_links(paths: list[Path]) -> None:
    checked = 0
    for path in paths:
        if not path.is_file():
            fail(f"link check: missing file {path}")
            continue
        text = strip_fences(path.read_text(encoding="utf-8"))
        for target in LINK.findall(text):
            target = target.strip("<>")
            if not target or target.startswith("#") or SCHEME.match(target):
                continue
            file_part = unquote(target.split("#", 1)[0])
            if not file_part:
                continue
            resolved = (path.parent / file_part).resolve()
            checked += 1
            if not resolved.exists():
                fail(f"{path.relative_to(RFC_DIR)}: link target does not exist: {target}")
    notes.append(f"relative links checked: {checked}")


# --- Main -------------------------------------------------------------------


def main() -> int:
    fixtures: list[dict] = []
    for family in FAMILIES:
        fixtures.extend(load_family(family))
    run_checks(fixtures)
    run_excerpt_fidelity(fixtures)
    run_markers(fixtures)
    markdown = sorted(CONTRACT.rglob("*.md")) + list(MARKER_FILES)
    check_links(markdown)

    if errors:
        print(f"FAIL: {len(errors)} problem(s)")
        for error in errors:
            print(f"  - {error}")
        for note in notes:
            print(f"  · {note}")
        return 1
    print(f"OK: {len(fixtures)} fixtures validated")
    for note in notes:
        print(f"  · {note}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
