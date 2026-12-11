// Footprints   /   choose Samples to load the three banks
setcpm(29);
track("Low", s("bd:1 ~ [~ bd:1] ~").gain(0.65));
track("Metal", s("hh(5,8,2)").gain(0.22).pan(0.68));
track("Bells", note("c4 [g4 eb4] ~ bb3").s("arpy").gain(0.38));
