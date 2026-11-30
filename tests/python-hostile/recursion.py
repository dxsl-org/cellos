# exit: 1
# output: RecursionError: .*
def down(n):
    return down(n + 1)

down(0)
