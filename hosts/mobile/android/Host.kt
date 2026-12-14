package example.mobile

import android.app.Application
import android.app.KeyguardManager
import android.content.Context
import android.os.Bundle
import android.telecom.*
import java.util.UUID

// Blueprint. Supply the process adapter and signed NshView factory in the
// application target. All channel receivers run in this same process.
interface ProcessHost {
    fun receive(delivery: ByteArray, locked: Boolean)
    fun rotate(channel: String, token: ByteArray)
    fun attach(id: String, connection: Connection): Boolean
    fun command(id: String, request: UUID, action: String)
    fun failed(id: String)
    fun dispatchUI(json: String): String
}

abstract class PhoneApp : Application() {
    abstract fun restoreHost(): ProcessHost
    lateinit var host: ProcessHost
        private set
    override fun onCreate() {
        super.onCreate()
        host = restoreHost() // local vault only, before Activity or service
    }

    // FCM, HMS and each vendor source set submit authenticated native data.
    fun incoming(bytes: ByteArray) {
        host.receive(bytes, getSystemService(KeyguardManager::class.java).isDeviceLocked)
    }

    // Activity recreation only replaces the signed view.
    fun mount(context: Context, make: (Context, (String) -> String) -> NshView): NshView =
        make(context, host::dispatchUI)

    // ReportIncoming action. RecoverTunnel uses an independent worker.
    fun report(account: PhoneAccountHandle, id: String) {
        val extras = Bundle().apply { putString(CALL, id) }
        try {
            getSystemService(TelecomManager::class.java).addNewIncomingCall(account, extras)
        } catch (_: SecurityException) {
            host.failed(id)
        }
    }
}

private const val CALL = "example.mobile.call"

class Calls : ConnectionService() {
    private val host get() = (application as PhoneApp).host
    override fun onCreateIncomingConnection(
        manager: PhoneAccountHandle?, request: ConnectionRequest
    ): Connection {
        val id = request.extras?.getString(CALL)
        if (id != null) {
            val call = VoiceConnection(id, host)
            // Check still live before showing a privacy-filtered notification.
            if (host.attach(id, call)) return call
            call.destroy()
        }
        return Connection.createFailedConnection(DisconnectCause(DisconnectCause.CANCELED))
    }
    override fun onCreateIncomingConnectionFailed(
        manager: PhoneAccountHandle?, request: ConnectionRequest
    ) {
        request.extras?.getString(CALL)?.let(host::failed)
    }
}

class VoiceConnection(private val id: String, private val host: ProcessHost) : Connection() {
    init {
        connectionProperties = PROPERTY_SELF_MANAGED
        setAudioModeIsVoip(true)
        setRinging()
    }
    private fun send(action: String) = host.command(id, UUID.randomUUID(), action)
    override fun onShowIncomingCallUi() = send("showPrivateNotification")
    override fun onAnswer() = send("answer")
    override fun onReject() = send("decline")
    override fun onDisconnect() = send("end")
    override fun onHold() = send("hold")
    override fun onUnhold() = send("resume")
    fun finish(reason: Int) {
        setDisconnected(DisconnectCause(reason))
        destroy()
    }
}
