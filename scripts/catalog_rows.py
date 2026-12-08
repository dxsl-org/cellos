"""Catalog rows as a `gui-apps` kernel resolves them, for the policy signer and
the catalog cross-check.

Kernel rows come from `scripts/catalog.generated.json` (`cells`). The graphical
stack's installs have no kernel row: `/bin/<program>` takes the row its signed
class selects (ADR-0039), where the class comes from `config/launch-classes.toml`
and the row from the export's `row_classes`. A class never applies to a path
that has a kernel row; such a table entry is an error, not a silent shadow.
"""

from __future__ import annotations

import json
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CATALOG_JSON = ROOT / "scripts" / "catalog.generated.json"
CLASS_TABLE = ROOT / "config" / "launch-classes.toml"


def load(catalog_path: Path = CATALOG_JSON, class_table: Path = CLASS_TABLE) -> tuple[dict, dict]:
    """`(catalog, rows)`: the parsed export and every path's row, kernel rows
    first. Class rows carry `"class"`. Raises ValueError on a table entry with
    an unknown class or a program that already has a kernel row."""
    catalog = json.loads(Path(catalog_path).read_text(encoding="utf-8"))
    rows = {cell["path"]: cell for cell in catalog["cells"]}
    with open(class_table, "rb") as f:
        table = tomllib.load(f).get("classes", {})
    for program, row_class in table.items():
        path = f"/bin/{program}"
        if row_class not in catalog["row_classes"]:
            raise ValueError(f"{class_table}: {program} has unknown class {row_class!r}")
        if path in rows:
            raise ValueError(f"{class_table}: {path} has a kernel row; a class never replaces it")
        rows[path] = {
            "path": path,
            "class": row_class,
            "ptrust": False,
            "trusted_core": False,
            **catalog["row_classes"][row_class],
        }
    return catalog, rows
