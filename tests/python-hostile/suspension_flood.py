# exit: 0
# output: flood done 20000
# args: --timeout 0
import os
n = 0
for i in range(20000):
    if not os.path.exists('nothing-here'):
        n += 1
print('flood', 'done', n)
