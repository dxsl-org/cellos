# exit: 1
# output: PermissionError: .*outside the working directory.*
open('/tmp/outside.txt', 'w').write('x')
