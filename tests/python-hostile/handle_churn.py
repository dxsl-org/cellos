# exit: 0
# output: handles ok 1000 1000
open('h.txt', 'w').write('h')
missing = 0
for i in range(1000):
    try:
        open('missing/x')
    except FileNotFoundError:
        missing += 1
found = 0
for i in range(1000):
    with open('h.txt') as f:
        found += len(f.read())
open('h2.txt', 'w').write('still writable')
print('handles', 'ok', missing, found)
