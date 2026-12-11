// Prism   /   two phrases, one shared motif
setcpm(27);
let theme = note("<[d4 a4 f4 e4] [c4 e4 g4 b4]>")
    .s("triangle").release(0.19).pan(0.63);
let answer = theme.rev().ply(2).gain("0.22 0.15");
track("Glass", arrange([4, theme], [4, answer]));

let tide = note("<[d3,a3] [c3,g3]>").attack(0.18);
track("Drift", tide.gain(0.16).pan(0.32));
track("Root", note("<d2 c2>").struct("x ~ x x ~")
    .s("sine").legato(0.7).gain(0.32));

let brush = s("noise(5,8,1)").hpf(5300)
    .legato(0.08).release(0.04).gain(0.065);
track("Brush", arrange([4, silence()], [4, brush]));
