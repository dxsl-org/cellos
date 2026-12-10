(function() {
    const implementors = Object.fromEntries([["desktop",[]],["lipos",[]]]);
    if (window.register_implementors) {
        window.register_implementors(implementors);
    } else {
        window.pending_implementors = implementors;
    }
})()
//{"start":59,"fragment_lengths":[14,13]}