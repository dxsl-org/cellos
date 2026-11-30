# exit: 0
# output: untorn ok
# open('w') truncates before write() sends the content (as in CPython), so an
# interrupt between the two leaves an empty file; a mix or a prefix never.
text = open('torn.txt').read()
whole = text in ('', 'A' * 4000, 'B' * 4000)
print('untorn', 'ok' if whole else repr(text[:8]) + ' ' + str(len(text)))
