package help.techmate.cogs

/** The Rust side (libcogs.so, crate cogs-app): every MIDI message goes straight to its audio thread. */
object Native {
    @JvmStatic external fun midi(status: Int, d1: Int, d2: Int)
    @JvmStatic external fun status(text: String, connected: Boolean)
    /** The activity's lifecycle: 1 resume, 2 pause, 3 start, 4 stop, 5 first window focus. */
    @JvmStatic external fun lifecycle(what: Int)
    /** The machine is running (not paused). */
    @JvmStatic external fun playing(): Boolean
    /** From the notification and the media session: 1 play, 2 pause, 3 stop. */
    @JvmStatic external fun control(what: Int)
    /** The window's top and bottom insets in pixels: cutout, status bar, navigation bar. */
    @JvmStatic external fun insets(top: Int, bottom: Int)
    /** The media output is Bluetooth (A2DP, LE audio, a hearing aid): no low-latency path there, so no trying for it. */
    @JvmStatic external fun route(bluetooth: Boolean)
    /** A file of the samples folder, read for a turntable: its name and bytes (null bytes: unreadable, with why). */
    @JvmStatic external fun sampleBytes(name: String?, bytes: ByteArray?, error: String?): Boolean
    /** A sample from the phone's own decoder: its start, interleaved 16-bit frames (false: long enough, stop), its end. */
    @JvmStatic external fun pcmBegin(name: String, rate: Int, channels: Int)
    @JvmStatic external fun pcmChunk(data: ShortArray, len: Int): Boolean
    @JvmStatic external fun pcmEnd(error: String?)
    /** The samples folder's name (null: none chosen, or no longer readable) and its audio files, one per line. */
    @JvmStatic external fun sampleList(folder: String?, names: String)
    /** A file the user picked to open, as text (null: cancelled or unreadable, with why). */
    @JvmStatic external fun fileText(text: String?, error: String?)
}

/** Hands each parsed message to Rust: one JNI call, no allocation. */
class NativeSink : MidiSink {
    override fun noteOn(ch: Int, note: Int, velocity: Int) = Native.midi(0x90 or ch, note, velocity)
    override fun noteOff(ch: Int, note: Int) = Native.midi(0x80 or ch, note, 0)
    override fun controlChange(ch: Int, cc: Int, value: Int) = Native.midi(0xB0 or ch, cc, value)
    override fun pitchBend(ch: Int, value14: Int) = Native.midi(0xE0 or ch, value14 and 0x7F, value14 shr 7)
}
