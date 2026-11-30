# exit: 1
# output: PermissionError: .*outside the working directory.*
open('../../bin/cellbox', 'rb').read()
