# exit: 1
# output: TimeoutError: .*
# args: --timeout 2
exec('while True:\n    pass')
