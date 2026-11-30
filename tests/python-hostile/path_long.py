# exit: 1
# output: (PermissionError|OSError): .*
open('a' * 5000, 'w')
