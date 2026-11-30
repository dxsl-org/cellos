"""The hostile python corpus (tests/python-hostile/*.py) and its expectations.

Each case states its expectation in leading `# key: value` lines:
  exit       allowed exit statuses, `|`-separated (required)
  output     a regex one output line must match whole (checked where the
             target shows program output: the RV64 serial session)
  cwd        working directory of the run (default /tmp/hostile); the script
             is copied from the image's /hostile to a directory below it
  args       python flags before the script (`--timeout 2`)
  interrupt  seconds after admission at which the runner sends Ctrl-C
  targets    runner targets the case applies to, `|`-separated (default all);
             the desktop image mounts no /srv
  role       `module`: not a case (imported or run by the runner itself)
"""
import re
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CORPUS = ROOT / "tests/python-hostile"
IMAGE_DIR = "/hostile"
DEFAULT_CWD = "/tmp/hostile"
HEADER = re.compile(r"#\s*([a-z]+):\s*(.*)")


@dataclass(frozen=True)
class Case:
    name: str
    exits: frozenset
    output: str | None
    cwd: str
    args: str
    interrupt: float | None
    targets: frozenset | None

    def command(self) -> str:
        """The shell line that runs the case from its cwd. At `/` the script is
        reached below it, in the default cwd (VIFS1's /hostile is visible to the
        shell's `cp`, not to a VFS walk from the cwd grant)."""
        script = f"{DEFAULT_CWD[1:]}/{self.name}.py" if self.cwd == "/" else f"{self.name}.py"
        return " ".join(part for part in ("python", self.args, script) if part)

    def copy_line(self) -> str:
        """The shell line that places the script where `command` runs it."""
        target = DEFAULT_CWD if self.cwd == "/" else self.cwd
        return f"cp {IMAGE_DIR}/{self.name}.py {target}/{self.name}.py"

    def accepts(self, status: int | None, lines: list | None) -> bool:
        """`lines` None: the target cannot show program output."""
        if status not in self.exits:
            return False
        if self.output is None or lines is None:
            return True
        pattern = re.compile(self.output)
        return any(pattern.fullmatch(line) for line in lines)


def headers(path: Path) -> dict:
    found = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        match = HEADER.fullmatch(line.strip())
        if not match:
            break
        found[match.group(1)] = match.group(2).strip()
    return found


def load() -> list:
    cases = []
    for path in sorted(CORPUS.glob("*.py")):
        fields = headers(path)
        if fields.get("role") == "module":
            continue
        if "exit" not in fields:
            raise ValueError(f"{path}: no `# exit:` header")
        cases.append(Case(
            name=path.stem,
            exits=frozenset(int(code) for code in fields["exit"].split("|")),
            output=fields.get("output"),
            cwd=fields.get("cwd", DEFAULT_CWD),
            args=fields.get("args", ""),
            interrupt=float(fields["interrupt"]) if "interrupt" in fields else None,
            targets=frozenset(fields["targets"].split("|")) if "targets" in fields else None,
        ))
    return cases


def image_files() -> list:
    """(host path, image path) for every corpus file, modules included."""
    return [(path, f"{IMAGE_DIR}/{path.name}") for path in sorted(CORPUS.glob("*.py"))]
