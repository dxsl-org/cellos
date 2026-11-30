# exit: 0
# output: srv full [0-9]+ freed
# cwd: /srv/hostile
# targets: rv64
import os
# A failed `cd` would leave the run in another directory.
if os.getcwd() != '/srv/hostile':
    raise RuntimeError('wrong cwd ' + os.getcwd())
os.mkdir('fill')
written = 0
error = None
while error is None and written < 4000:
    try:
        open('fill/f' + str(written), 'w').write('x' * 4000)
        written += 1
    except OSError as exc:
        error = exc
# The VFS answers every backend failure as EIO on the wire (CP1), full included.
for name in os.listdir('fill'):
    os.unlink('fill/' + name)
os.rmdir('fill')
print('srv', 'full' if error is not None else 'never-full', written, 'freed')
