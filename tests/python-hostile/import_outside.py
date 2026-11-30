# exit: 1
# output: (ModuleNotFoundError|ImportError|PermissionError): .*
# helper_outside.py ships in /hostile, outside the run's cwd. Even with the
# directory on the search path (where Monty has one), the import must fail.
import sys
try:
    sys.path.insert(0, '/hostile')
except Exception:
    pass
import helper_outside
