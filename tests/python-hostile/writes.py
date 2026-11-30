# exit: 0
# output: writes ok
# Monty's OSError has no errno attribute (the code is in the message) and no
# '+' modes: a second write() on one handle is the positional write.
try:
    open('big.bin', 'wb').write(bytes(5000))
    large = 'accepted'
except OSError as exc:
    large = 'refused' if 'Errno 27' in str(exc) else str(exc)
open('a.txt', 'w').write('abc')
open('a.txt', 'a').write('def')
f = open('c.txt', 'w')
f.write('abc')
f.write('XY')
f.close()
result = (large, open('a.txt').read(), open('c.txt').read())
print('writes', 'ok' if result == ('refused', 'abcdef', 'abcXY') else result)
