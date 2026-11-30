# exit: 1
# output: (PermissionError|ValueError): .*
open('a\x00b', 'w')
