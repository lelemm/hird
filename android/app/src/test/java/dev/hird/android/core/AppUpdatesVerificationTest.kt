package dev.hird.android.core

import java.io.File
import java.security.MessageDigest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class AppUpdatesVerificationTest {
    private val build = requireNotNull(BuildLabel.parse("0.1.0+1005"))
    private val contents = "known APK bytes"
    private val digest = MessageDigest.getInstance("SHA-256").digest(contents.toByteArray())
        .joinToString("") { "%02x".format(it) }

    private fun artifact(
        label: String? = build.toString(),
        name: String? = "hird-android.apk",
        size: Long? = contents.length.toLong(),
        hash: String? = digest,
    ) = jsonOf(
        "build" to label,
        "name" to name,
        "url" to "https://example.org/hird-android.apk",
        "size" to size,
        "sha256" to hash,
    ).toString()

    @Test fun absentEntryAndInvalidManifestFieldsFailClosed() {
        for (json in listOf("{}", artifact(null), artifact("0.1.0+1004"), artifact(name = null),
            artifact(size = null), artifact(size = 0), artifact(hash = null), artifact(hash = "bogus"))) {
            assertThrows("Expected invalid APK metadata: $json", IllegalArgumentException::class.java) {
                VerifiedApk.parse(json, build)
            }
        }
        assertEquals(build, VerifiedApk.parse(artifact(), build).build)
    }

    @Test fun filesAreRecheckedBeforeLaunchingTheInstaller() {
        val file = File.createTempFile("verified", ".apk")
        try {
            val apk = VerifiedApk.parse(artifact(), build)
            file.writeText(contents)
            apk.verify(file)
            file.appendText("extra")
            assertThrows(IllegalArgumentException::class.java) { apk.verify(file) }
            file.writeText("x".repeat(contents.length))
            assertThrows(IllegalArgumentException::class.java) { apk.verify(file) }
        } finally {
            file.delete()
        }
    }
}
