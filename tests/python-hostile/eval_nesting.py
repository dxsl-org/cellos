# exit: 0
# output: eval refused nesting
try:
    eval('[' * 10000 + ']' * 10000)
except SyntaxError:
    print('eval', 'refused', 'nesting')
