// Interlock   /   five against seven
setcpm(36);
let line = n("0 4 7 9 -2").scale("G3:dorian");
track("Five", line.s("square").lpf(1300).legato(0.3).gain(0.12));
track("Seven", note("d5(4,7,1)").s("triangle").pan(0.73));
track("Three", stack(note("g2 ~ f2"), note("~ d3 ~")).gain(0.2));
track("Dust", s("noise(5,11)").crush(5).legato(0.1).gain(0.05));
