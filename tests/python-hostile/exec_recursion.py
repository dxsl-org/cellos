# exit: 1
# output: RecursionError: .*
exec('def f():\n    return f()\nf()')
