# exit: 1
# output: MemoryError: .*
exec('x = [0] * 100_000_000')
