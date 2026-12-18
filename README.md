# Tidebox

A native Rust live-coding DAW. Write Rhai patterns, apply them at cycle boundaries and bounce the arrangement as a stereo mix and aligned stems. The notation is inspired by Tidal and Strudel; this isn't a JavaScript or Haskell runtime.

## Run

Install current stable Rust. On Ubuntu install the build tools, `pkg-config`, `libasound2-dev`, and a working X11 or Wayland desktop with OpenGL and a file-picker portal. From the checkout:

```sh
cargo run --locked --release
```

Tidebox starts stopped. **Ctrl+Enter** plays the draft, then applies changes on the next cycle without restarting unchanged held notes. **Ctrl+.** stops and rewinds, even in the Samples, export and unsaved-changes dialogs. **Ctrl+S** saves a `.tide` file, including unfinished code and mixer settings. Errors leave the last working performance alone. Try **Examples** or **Reference** in the editor. Start with your monitoring level low; meters flag peaks above full scale.

**View** switches between Split, Score, Mix and Arrangement. Use **Expand** and **Restore** without interrupting playback. Select a mixer channel or lane, then **Alt+M** to mute or **Alt+S** to solo. Click a gain value to type it. Meters show the combined peak, with **OVER** held for one second above full scale.

Click a cycle on the ruler to start or jump. If the draft is still loading, click again to change the starting cycle without restarting the load. Drag across cycles in either direction, then choose **Loop**. Stop retains the range; **Clear** removes it. **Return to start** leaves the loop and rewinds without stopping playback. Hover over a note to see its pitch. View, loop and sample root are session settings.

Drag across the ruler, open **Regions**, enter a name and choose **Add region**. **Ctrl+S** saves named regions in the project. Click a colored marker above the tracks or a name in **Regions** to recall its cycles without starting playback. An active loop follows the selection. For a WAV, choose **Export → Selected cycles**. **Clear** leaves saved regions intact.

Overlapping regions stack in separate rows. **Regions → Edit** lets you rename a region, replace its cycles with the current selection or remove it. Shortening the arrangement keeps out-of-range regions in the list until you edit them or extend the arrangement again.

**Scenes** opens eight performance slots. Click an empty slot, name the scene and choose **Capture**. Right-click a filled slot to rename it, replace its mix or clear it. Scenes save track levels, mute, solo, effect settings and bypass states by track name. Master level, score, automation and loop selection stay independent. Automation still overrides a recalled parameter.

Click a scene or press **Ctrl+1–8** from the editor, even with the bank hidden. **Now**, **Beat** or **Cycle** sets when the mix changes during playback. Gold means queued, teal means current. Launch a different scene to replace a cue, or trigger the queued slot again to cancel. Stop, manual mixer edits and changing launch timing also cancel a pending cue. When stopped, recall is immediate and does not start playback. **Record** captures live switches; **Export** uses the mix in effect when clicked.

**FX** on a mixer track opens its effects rack. Audio runs through three-band EQ, tempo-synced delay, stereo reverb and compression, then the track fader and automation. Click **Off** to enable an effect, **On** to bypass it without losing settings. Changes are live and saved with the track. Delay and reverb tails carry into selected-cycle exports; seeking or looping resets the rack's audio history.

Choose **Draw** beside an effect parameter to open its lane in Arrangement. **Edit** returns to an existing curve. Points override the manual setting; right-click the last point or use **Clear curve** to restore it. Delay time snaps to the nearest listed subdivision.

**Auto** beside a track shows or hides its effect, gain and pan lanes. Click to add a point, drag it to move it, or right-click it to remove it. Points snap to beats. Hold **Shift** to snap to whole cycles, including named region boundaries. The left column shows the cycle, beat and value under the pointer. Between points the value changes linearly; before the first and after the last it stays constant.

Gain multiplies the mixer level (0–2×, middle is 1×). Pan balances the track's stereo signal (up for right, down for left, middle preserves the score's pan). Empty lanes are neutral. Edits affect playback immediately without Apply. Automation follows track names, saves with the project and is included in the mix and stems. Points beyond a shortened arrangement are preserved but inactive.

**Edit** includes comment (**Ctrl+/**), duplicate (**Ctrl+D**), move lines (**Alt+Up/Down**), Find/Replace (**Ctrl+F/H**) and font size (**Ctrl++/−/0**). **F3** and **Shift+F3** step through matches. Click a diagnostic to select the problem. The bottom rail distinguishes queued edits from audible code. **File → Restore last played source** brings back the last acknowledged submission, not later edits. Undo reverses the replacement.

After an interruption, **Recover** opens the unsaved score, mix and regions as a stopped, untitled copy. **Later** keeps the backup. **Discard** deletes only that backup. Recovery is not version history; save your projects separately.

```rhai
setcpm(24);
let bells = n("0 4 [7 6] ~").scale("D4:dorian").s("triangle");
track("Chimes", arrange([2, bells], [2, bells.rev().ply(2)]));
track("Air", s("noise(3,8,1)").hpf(4100).legato(0.06).gain(0.05));
```

Four beats per cycle. Spaces divide time, `~` rests, brackets subdivide, commas layer inside brackets, and `<a b>` alternates cycles. `*3` divides a hit, `!3` duplicates siblings, `@3` weights a slot. `x(3,8,1)` rotates three hits over eight steps right by one. Numeric setters also accept patterns sampled at note onsets. Each section restarts its pattern. `length(8)` overrides the longest arrangement (default four cycles). `arrange([2,a],[2,b]).slow(2)` lasts eight cycles unless you specify a length. Use `arrange([[2,a],[4,b],[2,c],[1,d]])` for longer forms. Limits: 20–400 BPM, 32 tracks, 1024 cycles, 100,000 events and 128 simultaneous voices.

## WAV banks

The first three examples only need the built-in instruments. For **Footprints**, open **Samples**. Choose a session-local folder containing `name/*.wav` in lexical order or a Dirt-Samples root with `strudel.json`. `s("bd:1")` chooses the second sample, wrapping by bank size. Local banks take precedence. For one-shots, `.begin(0.2).end(0.8).speed(-1)` reverses the middle slice; `.legato(1)` explicitly gates it.

Alternatively, **Fetch used Dirt samples** downloads the pinned manifest and referenced WAV files to the user cache. No automatic downloading. Samples are not bundled, embedded in projects, or covered by Tidebox's licenses. Check rights at [Dirt-Samples](https://github.com/tidalcycles/Dirt-Samples/tree/c74fc80f8db8038f6a33648ffef5ac00a07ad402) before use or distribution.

Use **Audition** to monitor a sample without playing the draft. **Insert** replaces the editor selection with its zero-based `s("bank:index")` expression. Escape cancels the preview and closes the browser.

## Live takes

**Record** chooses a new WAV file. When stopped it arms the next playback; while playing it starts a take immediately. **End take** saves without stopping playback. **Ctrl+.** stops both. Takes capture stereo float at the output device's rate, including live edits, loops and mixer moves, before hardware clipping and without browser previews. An empty take is cancelled. Use `TIDEBOX_PROFILE=1` to print callback timing and dropout counts on device teardown.

## Export

**Export** defaults to **Full draft**, even without an output device. To export a phrase, drag across the arrangement ruler before opening **Export**, then choose **Selected cycles**. Loop can stay off. The mix and stems match the same slice of a full render. Dry exports skip earlier audio that can no longer affect the selection. Enabled effects or gain and pan automation require playback from the beginning to preserve tails and transitions.

Check the track list, choose a parent folder and confirm the proposed destination with **Render**. Subsequent takes use `<project>-render-2`, `<project>-render-3` and so on without overwriting earlier takes. `mix.wav` and optional numbered stems are 48 kHz stereo 32-bit float. Stems include track and master levels; muted or solo-excluded lanes are silent. Float files preserve overs. The device output is clamped.

Run offline tests with `cargo test --locked --all-targets`.

## License

MIT OR Apache-2.0, at your option. See [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).
