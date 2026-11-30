# exit: 1|137
# output: (MemoryError: .*|.*hard memory limit.*)
# One growing object: the PAL never resizes in place, so the old and new
# buffers coexist and the heap can run out before the soft limit trips.
items = []
while True:
    items.append(len(items))
