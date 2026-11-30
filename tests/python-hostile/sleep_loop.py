# exit: 1
# output: TimeoutError: time limit exceeded.*
# args: --timeout 3
# Sleep suspends to the host, where Monty's feed timer is paused: the cell's
# own deadline must still end the run.
import time
while True:
    time.sleep(10)
