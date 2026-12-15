package io.actrium.app.core.actr

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import androidx.annotation.VisibleForTesting
import io.actrium.app.rust.GuestLocalStorage
import java.io.File
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Process-wide Publisher trust store and encrypted split Guest storage backed by
 * actrium-core. Mirrors macOS GuestStorageDatabase: Publisher trust lives in its
 * own SQLite database while Guest values are SQLCipher-encrypted under a random
 * key wrapped by a non-exportable Android Keystore AES-GCM key.
 */
object CoreGuestStorage {
    private val lock = Any()
    @Volatile private var sharedPublisher: GuestLocalStorage? = null
    @Volatile private var sharedGuest: GuestLocalStorage? = null

    class Stores internal constructor(
        val publisher: GuestLocalStorage,
        val guest: GuestLocalStorage,
    )

    /** Publisher trust opens on its own so Guest key/DB failures never block front resolution. */
    fun publisherStore(context: Context): GuestLocalStorage =
        sharedPublisher ?: synchronized(lock) {
            sharedPublisher ?: openPublisher(defaultDirectory(context)).also { sharedPublisher = it }
        }

    fun guestStore(context: Context): GuestLocalStorage =
        sharedGuest ?: synchronized(lock) {
            sharedGuest ?: openGuest(defaultDirectory(context), publisherStore(context))
                .also { sharedGuest = it }
        }

    private fun defaultDirectory(context: Context): File =
        File(context.noBackupFilesDir, DIRECTORY_NAME)

    private fun openPublisher(directory: File): GuestLocalStorage {
        check(directory.mkdirs() || directory.isDirectory) {
            "Could not create the Guest storage directory"
        }
        return GuestLocalStorage(File(directory, PUBLISHER_DB_NAME).absolutePath)
    }

    private fun openGuest(directory: File, publisher: GuestLocalStorage): GuestLocalStorage {
        val keyFile = AtomicFile(File(directory, KEY_FILE_NAME))
        val key = loadOrCreateKey(keyFile)
        return try {
            GuestLocalStorage.newEncryptedSplit(
                File(directory, GUEST_DB_NAME).absolutePath,
                publisher,
                key,
            )
        } finally {
            key.fill(0)
        }
    }

    private fun loadOrCreateKey(keyFile: AtomicFile): ByteArray {
        if (exists(keyFile)) {
            return decryptKey(keyFile.readFully())
        }
        val key = ByteArray(32).also(SecureRandom()::nextBytes)
        try {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, wrappingKey(create = true))
            cipher.updateAAD(KEY_AAD)
            val record = byteArrayOf(VERSION.toByte()) + cipher.iv + cipher.doFinal(key)
            write(keyFile, record)
            return key
        } catch (error: Throwable) {
            key.fill(0)
            throw error
        }
    }

    private fun decryptKey(record: ByteArray): ByteArray {
        check(record.size == 61 && record[0] == VERSION.toByte()) {
            "Invalid Guest storage key record"
        }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(
            Cipher.DECRYPT_MODE,
            wrappingKey(create = false),
            GCMParameterSpec(128, record.copyOfRange(1, 13)),
        )
        cipher.updateAAD(KEY_AAD)
        return cipher.doFinal(record, 13, record.size - 13)
    }

    private fun exists(file: AtomicFile): Boolean =
        file.baseFile.exists() || File(file.baseFile.path + ".bak").exists()

    private fun write(file: AtomicFile, bytes: ByteArray) {
        val stream = file.startWrite()
        try {
            stream.write(bytes)
            file.finishWrite(stream)
        } catch (error: Exception) {
            file.failWrite(stream)
            throw error
        }
    }

    private fun wrappingKey(create: Boolean): SecretKey {
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        keyStore.getKey(KEYSTORE_ALIAS, null)?.let { return it as SecretKey }
        check(create) { "Guest storage wrapping key is unavailable" }
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
            init(
                KeyGenParameterSpec.Builder(
                    KEYSTORE_ALIAS,
                    KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
                )
                    .setKeySize(256)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setRandomizedEncryptionRequired(true)
                    .build(),
            )
            generateKey()
        }
    }

    @VisibleForTesting
    internal fun openForTesting(directory: File): Stores {
        val publisher = openPublisher(directory)
        return Stores(publisher, openGuest(directory, publisher))
    }

    @VisibleForTesting
    internal fun resetForTesting() {
        synchronized(lock) {
            sharedGuest?.let { runCatching { it.close() } }
            sharedPublisher?.let { runCatching { it.close() } }
            sharedGuest = null
            sharedPublisher = null
        }
    }

    private const val DIRECTORY_NAME = "guest-storage"
    private const val PUBLISHER_DB_NAME = "guest-local-storage.sqlite"
    private const val GUEST_DB_NAME = "guest-storage.sqlite"
    private const val KEY_FILE_NAME = "guest-storage.key"
    private const val KEYSTORE_ALIAS = "actrium.guest-storage.wrap"
    private const val VERSION = 1
    private val KEY_AAD = "actrium.guest-storage/v1".toByteArray(Charsets.UTF_8)
}
