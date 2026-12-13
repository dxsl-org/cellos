(function() {
    var type_impls = Object.fromEntries([["cellbox",[]],["ocel",[]],["text_engine",[]]]);
    if (window.register_type_impls) {
        window.register_type_impls(type_impls);
    } else {
        window.pending_type_impls = type_impls;
    }
})()
//{"start":55,"fragment_lengths":[14,12,19]}