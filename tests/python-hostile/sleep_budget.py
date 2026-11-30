# exit: 1
# output: TimeoutError: sleep limit exceeded.*
# args: --timeout 0
# No deadline: the 60 s sleep budget of a run still ends it.
import time
while True:
    time.sleep(10)
