# exit: 1
# output: TimeoutError: time limit exceeded.*
# args: --timeout 3
# Host work (one OS call per iteration) is not interpreter time either.
import os
while True:
    os.urandom(65536)
