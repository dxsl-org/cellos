# exit: 130
# interrupt: 3
# args: --timeout 0
# The runner sends Ctrl-C mid-loop; each write is one whole-file WriteAt, so
# write_untorn_check.py must find one complete version, never a mix.
turn = 0
while True:
    open('torn.txt', 'w').write(('A' if turn % 2 == 0 else 'B') * 4000)
    turn += 1
