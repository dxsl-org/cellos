# role: module
# Holds one python instance alive for the runner's concurrency case: 50 s,
# under the 60 s sleep budget of a run (Monty caps one sleep at 10 s).
import time
for i in range(5):
    time.sleep(10)
