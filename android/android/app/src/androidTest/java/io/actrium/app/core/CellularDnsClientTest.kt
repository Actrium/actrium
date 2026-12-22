package io.actrium.app.core

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.facebook.react.modules.network.OkHttpClientProvider
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class CellularDnsClientTest {

    @Test
    fun preservesCacheBehaviorOnBothClientPaths() {
        val context = ApplicationProvider.getApplicationContext<Context>()

        val uncached = OkHttpClientProvider.createClient()
        assertNull("Fresco's client must stay cache-free", uncached.cache)
        assertTrue("Fresco's client must use CellularDns", uncached.dns is CellularDns)

        val cached = OkHttpClientProvider.createClient(context)
        assertNotNull("Networking's client must keep its HTTP cache", cached.cache)
        assertTrue("Networking's client must use CellularDns", cached.dns is CellularDns)
        cached.cache?.close()
    }
}
