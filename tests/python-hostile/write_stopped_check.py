# exit: 0
# output: writer stopped
# Runs right after write_interrupted: a writer that survived Ctrl-C would keep
# alternating the file between the A and B versions.
import time
first = open('torn.txt').read()
time.sleep(2)
second = open('torn.txt').read()
print('writer', 'stopped' if first == second else 'still running')
