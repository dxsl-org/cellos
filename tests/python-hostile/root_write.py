# exit: 1
# output: PermissionError: .*python --write.*
# cwd: /
open('/tmp/root-write.txt', 'w')
