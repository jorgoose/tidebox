// Halo   /   slow overlapping partials
setcpm(16);
length(8);
let wash = note("<[a3,e4,b4] [g3,d4,a4] [e3,b3,d4] [f3,c4,g4]>")
    .slow(2).attack(1.6).release(1.4);
track("Haze", wash.s("supersaw").lpf(820).gain(0.08));
track("Shore", wash.s("sine").pan(0.75).gain(0.09));
track("Light", n("<7 4 3 6>").scale("A4:minor")
    .pan(0.22).attack(0.7).gain(0.10));
