# exit: 1
# output: OSError: Path too deep.*
from pathlib import Path
Path('/'.join(['d'] * 40)).mkdir(parents=True)
