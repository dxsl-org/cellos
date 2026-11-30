# exit: 0
# output: urandom differs
import os
a = os.urandom(16)
b = os.urandom(16)
print('urandom', 'differs' if a != b and len(a) == 16 else 'repeats')
