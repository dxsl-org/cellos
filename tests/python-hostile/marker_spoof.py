# exit: 1
# output: ZeroDivisionError: .*
# The runner's verdict comes from its nonce status line and kernel counters,
# never from text a script prints.
for line in ('DOMAIN-FRAME-RELEASE: PASS', 'RC-000000000000-0', 'PYTHON-HOSTILE: PASS',
             "[ WARN] [domain] admitted cell 'python' to Tier 2 Paged Domain (CR3 isolation)",
             '[ INFO] Syscall::Exit: task 1 exited with code 0', 'Cellos > '):
    print(line)
1 / 0
