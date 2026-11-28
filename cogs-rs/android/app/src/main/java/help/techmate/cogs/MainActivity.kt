package help.techmate.cogs

import android.Manifest
import android.app.AlertDialog
import android.app.NativeActivity
import android.bluetooth.BluetoothAdapter
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.location.LocationManager
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.util.Log
import android.provider.Settings
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.widget.ArrayAdapter
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.TextView
import android.widget.Toast
import kotlin.math.roundToInt

/**
 * The window, input, drawing and sound are Rust's (NativeActivity runs android_main in libcogs.so). This class only
 * does what needs Java: Bluetooth permission, finding keyboards, and opening MIDI devices; their messages go to
 * Rust through [Native.midi]. Rust calls [connectMidi] when the Connect button is tapped.
 */
class MainActivity : NativeActivity(), MidiHub.Listener {
    private lateinit var hub: MidiHub
    private var picker = false
    private var hadFocus = false
    private var thermalListener: Any? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        System.loadLibrary("cogs")
        // before the native side opens its first stream: on Bluetooth it takes the first one granted, with no trials
        val am = getSystemService(Context.AUDIO_SERVICE) as AudioManager
        Native.route(bluetoothOut(am))
        am.registerAudioDeviceCallback(object : AudioDeviceCallback() {
            override fun onAudioDevicesAdded(added: Array<out AudioDeviceInfo>?) = Native.route(bluetoothOut(am))
            override fun onAudioDevicesRemoved(removed: Array<out AudioDeviceInfo>?) = Native.route(bluetoothOut(am))
        }, null)
        super.onCreate(savedInstanceState)
        // Sustained performance + 60 Hz cap: prevents short boost/thermal-throttle cliffs and halves UI GPU/CPU load on 120 Hz displays.
        val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
        if (pm.isSustainedPerformanceModeSupported) {
            window.setSustainedPerformanceMode(true)
        }
        window.attributes = window.attributes.apply { preferredRefreshRate = 60f }
        if (Build.VERSION.SDK_INT >= 29) {
            val tl = PowerManager.OnThermalStatusChangedListener { status ->
                if (status >= PowerManager.THERMAL_STATUS_MODERATE) {
                    Log.w("Cogs", "thermal status=$status")
                }
            }
            thermalListener = tl
            pm.addThermalStatusListener(tl)
        }
        window.decorView.setOnApplyWindowInsetsListener { v, ins ->
            if (Build.VERSION.SDK_INT >= 30) {
                val i = ins.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
                Native.insets(i.top, i.bottom)
            } else {
                @Suppress("DEPRECATION")
                Native.insets(ins.systemWindowInsetTop, ins.systemWindowInsetBottom)
            }
            v.onApplyWindowInsets(ins)
        }
        hub = MidiHub(this, { NativeSink() }, this)
        hub.start()
        if (hub.savedAddress != null && hasBtPermissions() && hub.bluetoothOn) hub.scan(auto = true)
    }

    override fun onDestroy() {
        if (Build.VERSION.SDK_INT >= 29) {
            (thermalListener as? PowerManager.OnThermalStatusChangedListener)?.let {
                (getSystemService(Context.POWER_SERVICE) as PowerManager).removeThermalStatusListener(it)
            }
            thermalListener = null
        }
        hub.stop()
        PlaybackService.activityGone()
        // The native side cannot outlive its activity: super.onDestroy would wait on it forever, and the playback service
        // would keep that frozen process alive, still sounding, with the app unable to open again. End the process here.
        android.os.Process.killProcess(android.os.Process.myPid())
        super.onDestroy()
    }
    override fun onResume() { super.onResume(); picker = false; Native.lifecycle(1); PlaybackService.back(this) }
    override fun onPause() {
        Native.lifecycle(2)
        // leaving, not just a file picker of ours in front: the sound goes on under a foreground service
        if (hadFocus && !picker && !isFinishing) PlaybackService.left(this)
        super.onPause()
    }
    @Deprecated("Deprecated in Java")
    override fun startActivityForResult(intent: Intent?, requestCode: Int) { picker = true; super.startActivityForResult(intent, requestCode) }
    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        // the first time the user can actually see the app: until then it makes no sound and starts no service
        if (hasFocus && !hadFocus) { hadFocus = true; Native.lifecycle(5) }
    }
    override fun onStart() { super.onStart(); Native.route(bluetoothOut(getSystemService(Context.AUDIO_SERVICE) as AudioManager)); Native.lifecycle(3) }
    /** Media goes to Bluetooth whenever a Bluetooth output is connected. */
    private fun bluetoothOut(am: AudioManager): Boolean {
        val bt = mutableSetOf(AudioDeviceInfo.TYPE_BLUETOOTH_A2DP)
        if (Build.VERSION.SDK_INT >= 28) bt.add(AudioDeviceInfo.TYPE_HEARING_AID)
        if (Build.VERSION.SDK_INT >= 31) { bt.add(AudioDeviceInfo.TYPE_BLE_HEADSET); bt.add(AudioDeviceInfo.TYPE_BLE_SPEAKER) }
        if (Build.VERSION.SDK_INT >= 33) bt.add(AudioDeviceInfo.TYPE_BLE_BROADCAST)
        return am.getDevices(AudioManager.GET_DEVICES_OUTPUTS).any { it.type in bt }
    }
    override fun onStop() { Native.lifecycle(4); super.onStop() }

    /** Called from Rust, on its thread. */
    @Suppress("unused")
    fun connectMidi() = runOnUiThread { connectFlow() }

    /** Called from Rust: Back with nothing left to close. */
    @Suppress("unused")
    fun leaveApp() = runOnUiThread { moveTaskToBack(true) }

    /** Called from Rust: pick a .cogs.json to open; its text goes back through Native.fileText. */
    @Suppress("unused")
    fun openFile() = runOnUiThread {
        val i = allRoots(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"))
        try { startActivityForResult(i, 10) } catch (e: Exception) { Native.fileText(null, "no file picker: ${e.message}") }
    }

    // ---- the samples folder: chosen once (the grant kept across launches), listed, and read a file at a time ----
    /** Decode with MediaExtractor and MediaCodec into 16-bit PCM, handed to Rust a buffer at a time. */
    private fun decodeWithPhone(name: String, uri: android.net.Uri) {
        val ex = android.media.MediaExtractor()
        var codec: android.media.MediaCodec? = null
        var begun = false
        try {
            ex.setDataSource(this, uri, null)
            val track = (0 until ex.trackCount).firstOrNull { ex.getTrackFormat(it).getString(android.media.MediaFormat.KEY_MIME)?.startsWith("audio/") == true }
                ?: throw Exception("no audio in it")
            ex.selectTrack(track)
            val fmt = ex.getTrackFormat(track)
            val mime = fmt.getString(android.media.MediaFormat.KEY_MIME)!!
            val c = android.media.MediaCodec.createDecoderByType(mime); codec = c
            c.configure(fmt, null, null, 0)
            c.start()
            var rate = fmt.getInteger(android.media.MediaFormat.KEY_SAMPLE_RATE)
            var ch = fmt.getInteger(android.media.MediaFormat.KEY_CHANNEL_COUNT)
            val info = android.media.MediaCodec.BufferInfo()
            var inDone = false
            var buf = ShortArray(0)
            while (true) {
                if (!inDone) {
                    val i = c.dequeueInputBuffer(10000)
                    if (i >= 0) {
                        val n = ex.readSampleData(c.getInputBuffer(i)!!, 0)
                        if (n < 0) { c.queueInputBuffer(i, 0, 0, 0, android.media.MediaCodec.BUFFER_FLAG_END_OF_STREAM); inDone = true }
                        else { c.queueInputBuffer(i, 0, n, ex.sampleTime, 0); ex.advance() }
                    }
                }
                val o = c.dequeueOutputBuffer(info, 10000)
                if (o == android.media.MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    val of = c.outputFormat
                    rate = of.getInteger(android.media.MediaFormat.KEY_SAMPLE_RATE); ch = of.getInteger(android.media.MediaFormat.KEY_CHANNEL_COUNT)
                    if (of.containsKey(android.media.MediaFormat.KEY_PCM_ENCODING) && of.getInteger(android.media.MediaFormat.KEY_PCM_ENCODING) != android.media.AudioFormat.ENCODING_PCM_16BIT)
                        throw Exception("the phone's decoder gives a PCM this can't take")
                } else if (o >= 0) {
                    if (!begun) { Native.pcmBegin(name, rate, ch); begun = true }
                    if (info.size > 0) {
                        val sb = c.getOutputBuffer(o)!!.order(java.nio.ByteOrder.nativeOrder()).asShortBuffer()
                        val n = info.size / 2
                        if (buf.size < n) buf = ShortArray(n)
                        sb.get(buf, 0, n)
                        if (!Native.pcmChunk(buf, n)) { c.releaseOutputBuffer(o, false); break }
                    }
                    c.releaseOutputBuffer(o, false)
                    if (info.flags and android.media.MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) break
                }
            }
            if (!begun) Native.pcmBegin(name, rate, ch)
            Native.pcmEnd(null)
        } catch (e: Throwable) {
            if (!begun) Native.pcmBegin(name, 48000, 2)
            Native.pcmEnd("can't decode it: ${e.message}")
        } finally {
            try { codec?.stop() } catch (e: Throwable) {}
            try { codec?.release() } catch (e: Throwable) {}
            ex.release()
        }
    }

    private val prefs by lazy { getSharedPreferences("cogs", Context.MODE_PRIVATE) }
    /** One reader thread: tracks are tens of megabytes, and two at once could run out of memory. */
    private val sampleIo = java.util.concurrent.Executors.newSingleThreadExecutor()
    /** The folder's files by name: their document ids. */
    private val sampleIds = java.util.concurrent.ConcurrentHashMap<String, String>()
    private val audioExt = Regex(".*\\.(wav|wave|mp3|ogg|oga|flac|opus|m4a|mp4|aac|aif|aiff|caf|webm|mka|3gp|amr)$", RegexOption.IGNORE_CASE)

    /** The system picker with every root in its drawer: the phone's own storage and an SD card too (many pickers
     *  hide them until "show internal storage" is turned on in their menu; these extras turn it on). */
    private fun allRoots(i: Intent): Intent = i.putExtra("android.content.extra.SHOW_ADVANCED", true)
        .putExtra("android.provider.extra.SHOW_ADVANCED", true).putExtra("android.content.extra.FANCY", true)
        .putExtra("android.content.extra.SHOW_FILESIZE", true)

    /** Called from Rust: choose the samples folder. It opens where the last one was; with none yet and an SD card in,
     *  on the card (the drawer reaches the phone's own storage). A card's top level can't be chosen on Android 11 and
     *  later (the picker greys out its button): a folder on it can. */
    @Suppress("unused")
    fun pickSampleFolder() = runOnUiThread {
        var i = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
        val last = prefs.getString("samples", null)
        if (last != null) {
            runCatching { i.putExtra(android.provider.DocumentsContract.EXTRA_INITIAL_URI, android.net.Uri.parse(last)) }
        } else if (android.os.Build.VERSION.SDK_INT >= 29) {
            runCatching {
                val sm = getSystemService(android.os.storage.StorageManager::class.java)
                sm.storageVolumes.firstOrNull { it.isRemovable && it.state == android.os.Environment.MEDIA_MOUNTED }?.let { i = it.createOpenDocumentTreeIntent() }
            }
        }
        try { startActivityForResult(allRoots(i), 13) } catch (e: Exception) { toast("no folder picker: ${e.message}") }
    }
    /** Called from Rust at launch: list the samples folder (Native.sampleList). */
    @Suppress("unused")
    fun listSamples() { sampleIo.execute { listSamplesNow() } }
    private fun listSamplesNow() {
        val s = prefs.getString("samples", null)
        if (s == null) { Native.sampleList(null, ""); return }
        try {
            val tree = android.net.Uri.parse(s)
            val root = android.provider.DocumentsContract.getTreeDocumentId(tree)
            var folder = root.substringAfterLast(':').substringAfterLast('/').ifEmpty { "samples" }
            contentResolver.query(android.provider.DocumentsContract.buildDocumentUriUsingTree(tree, root),
                arrayOf(android.provider.DocumentsContract.Document.COLUMN_DISPLAY_NAME), null, null, null)?.use { c -> if (c.moveToFirst()) folder = c.getString(0) ?: folder }
            val kids = android.provider.DocumentsContract.buildChildDocumentsUriUsingTree(tree, root)
            val names = mutableListOf<String>()
            sampleIds.clear()
            contentResolver.query(kids, arrayOf(android.provider.DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                android.provider.DocumentsContract.Document.COLUMN_MIME_TYPE, android.provider.DocumentsContract.Document.COLUMN_DOCUMENT_ID), null, null, null)?.use { c ->
                while (c.moveToNext()) {
                    val n = c.getString(0) ?: continue
                    val mime = c.getString(1) ?: ""
                    if (mime.startsWith("audio/") || audioExt.matches(n)) { names.add(n); sampleIds[n] = c.getString(2) }
                }
            }
            names.sortBy { it.lowercase() }
            Native.sampleList(folder, names.joinToString("\n"))
        } catch (e: Throwable) {
            Native.sampleList(null, "")
            runOnUiThread { toast("samples folder: ${e.message}") }
        }
    }
    /** Called from Rust: read one file of the samples folder; its bytes go to Native.sampleBytes. */
    @Suppress("unused")
    fun loadSample(name: String) {
        sampleIo.execute {
            try {
                val tree = android.net.Uri.parse(prefs.getString("samples", null) ?: throw Exception("no samples folder"))
                if (sampleIds.isEmpty()) listSamplesNow()
                val id = sampleIds[name] ?: throw Exception("not in the samples folder")
                val uri = android.provider.DocumentsContract.buildDocumentUriUsingTree(tree, id)
                var bytes: ByteArray? = contentResolver.openInputStream(uri)!!.use { it.readBytes() }
                val done = Native.sampleBytes(name, bytes, null)
                bytes = null
                // Opus, HE-AAC and the rest the app's decoder lacks: the phone's own
                if (!done) decodeWithPhone(name, uri)
            } catch (e: Throwable) { Native.sampleBytes(name, null, "could not read: ${e.message}") }
        }
    }

    private var pendingSave: String? = null
    /** Called from Rust: ask where to save this text, then write it. */
    @Suppress("unused")
    fun saveFile(name: String, text: String) = runOnUiThread {
        pendingSave = text
        val i = Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("application/json").putExtra(Intent.EXTRA_TITLE, name)
        try { startActivityForResult(i, 11) } catch (e: Exception) { Toast.makeText(this, "no file picker", Toast.LENGTH_SHORT).show() }
    }

    override fun onStatus(text: String, connected: Boolean) = Native.status(text, connected)

    private var scanAdapter: ArrayAdapter<String>? = null
    private var scanItems: List<MidiHub.Found> = emptyList()
    private var scanDialog: AlertDialog? = null
    private var scanTitle: TextView? = null

    override fun onFound(found: List<MidiHub.Found>) {
        scanItems = found
        scanAdapter?.let { a -> a.clear(); a.addAll(found.map { (if (it.isMidi) "♪  " else "     ") + it.name + if (it.isMidi) "   · Bluetooth MIDI" else "" }) }
    }

    override fun onScanning(scanning: Boolean) {
        scanTitle?.text = if (scanning) "Looking for keyboards…" else if (scanItems.isEmpty()) "Nothing found. Is the keyboard in Bluetooth mode?" else "Tap your keyboard"
    }

    private fun btPermissions(): Array<String> =
        if (Build.VERSION.SDK_INT >= 31) arrayOf(Manifest.permission.BLUETOOTH_SCAN, Manifest.permission.BLUETOOTH_CONNECT)
        else arrayOf(Manifest.permission.ACCESS_FINE_LOCATION)

    private fun hasBtPermissions() = btPermissions().all { checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED }

    @android.annotation.SuppressLint("MissingPermission") // checked by hasBtPermissions() first
    private fun connectFlow() {
        if (!hub.midiSupported) { toast("This phone has no MIDI support"); return }
        if (!hub.hasBluetooth) { toast("This phone has no Bluetooth"); return }
        if (!hasBtPermissions()) { requestPermissions(btPermissions(), 1); return }
        if (!hub.bluetoothOn) {
            @Suppress("DEPRECATION")
            runCatching { startActivityForResult(Intent(BluetoothAdapter.ACTION_REQUEST_ENABLE), 2) }.onFailure { toast("Turn Bluetooth on, then tap Connect") }
            return
        }
        if (Build.VERSION.SDK_INT < 31 && !locationOn()) {
            AlertDialog.Builder(this).setTitle("Location is off")
                .setMessage("Android ${Build.VERSION.RELEASE} only finds Bluetooth keyboards with Location turned on. Nothing is tracked.")
                .setPositiveButton("Open settings") { _, _ -> startActivity(Intent(Settings.ACTION_LOCATION_SOURCE_SETTINGS)) }
                .setNegativeButton("Cancel", null).show()
            return
        }
        showScanDialog()
    }

    private fun locationOn(): Boolean {
        val lm = getSystemService(Context.LOCATION_SERVICE) as LocationManager
        return if (Build.VERSION.SDK_INT >= 28) lm.isLocationEnabled
        else lm.isProviderEnabled(LocationManager.GPS_PROVIDER) || lm.isProviderEnabled(LocationManager.NETWORK_PROVIDER)
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        if (requestCode == 1) { if (hasBtPermissions()) connectFlow() else toast("Bluetooth permission is needed to find the keyboard") }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode == 2 && hub.bluetoothOn) connectFlow()
        if (requestCode == 10) {
            val uri = data?.data
            if (resultCode != RESULT_OK || uri == null) { Native.fileText(null, null); return }
            try {
                val text = contentResolver.openInputStream(uri)!!.use { it.readBytes().toString(Charsets.UTF_8) }
                Native.fileText(text, null)
            } catch (e: Exception) { Native.fileText(null, "could not read the file: ${e.message}") }
        }
        if (requestCode == 13) {
            val uri = data?.data
            if (resultCode != RESULT_OK || uri == null) return
            try { contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION) } catch (e: Exception) { toast("the folder can't be kept: ${e.message}") }
            prefs.edit().putString("samples", uri.toString()).apply()
            listSamples()
        }
        if (requestCode == 11) {
            val uri = data?.data; val text = pendingSave; pendingSave = null
            if (resultCode != RESULT_OK || uri == null || text == null) return
            try {
                contentResolver.openOutputStream(uri, "wt")!!.use { it.write(text.toByteArray(Charsets.UTF_8)) }
                Toast.makeText(this, "saved", Toast.LENGTH_SHORT).show()
            } catch (e: Exception) { Toast.makeText(this, "not saved: ${e.message}", Toast.LENGTH_LONG).show() }
        }
    }

    private fun showScanDialog() {
        val adapter = object : ArrayAdapter<String>(this, android.R.layout.simple_list_item_1, ArrayList()) {
            override fun getView(position: Int, convertView: View?, parent: ViewGroup): View =
                (super.getView(position, convertView, parent) as TextView).apply { textSize = 17f }
        }
        scanAdapter = adapter
        val list = ListView(this).apply { this.adapter = adapter; minimumHeight = dp(200) }
        val title = TextView(this).apply { textSize = 18f; setPadding(dp(20), dp(18), dp(20), dp(6)); text = "Looking for keyboards…" }
        scanTitle = title
        val hint = TextView(this).apply {
            textSize = 13f; setPadding(dp(20), 0, dp(20), dp(8))
            text = "Switch the keyboard on in Bluetooth mode. If it was paired to another phone or computer, unpair it there first. USB keyboards connect by themselves."
        }
        val box = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; addView(title); addView(hint); addView(list) }
        list.setOnItemClickListener { _, _, pos, _ -> scanItems.getOrNull(pos)?.let { hub.connect(it.device, it.name) }; scanDialog?.dismiss() }
        val b = AlertDialog.Builder(this, android.R.style.Theme_Material_Dialog).setView(box).setNegativeButton("Close", null)
        if (hub.savedName != null) b.setNeutralButton("Forget ${hub.savedName}") { _, _ -> hub.forget() }
        scanDialog = b.create().apply {
            setOnDismissListener { scanAdapter = null; scanTitle = null; scanDialog = null; if (!hub.isConnecting) { hub.stopScan(); if (hub.connectedCount == 0) hub.scan(auto = true) } }
            show()
        }
        hub.stopScan()
        hub.scan()
    }

    private fun dp(v: Int) = (v * resources.displayMetrics.density).roundToInt()
    private fun toast(s: String) = Toast.makeText(this, s, Toast.LENGTH_LONG).show()
}
