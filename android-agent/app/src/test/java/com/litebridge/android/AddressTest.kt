package com.litebridge.android

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AddressTest {
    @Test fun normalizesPastedAddresses() {
        for (address in listOf("100.88.2.3", "100.88.2.3:18420", "https://100.88.2.3/",
            " 100.88.2.3\u200e ", "100.88.2.3 ： 18420", "HTTPS://100.88.2.3:18420")) {
            assertEquals("https://100.88.2.3:18420", Prefs.hubBase(address))
        }
        assertEquals("https://host.example.ts.net:18420", Prefs.hubBase("host.example.ts.net"))
        for (bad in listOf("", "https://a@host", "host:70000", "host/file", "two addresses")) {
            assertNull(Prefs.hubBase(bad))
        }
    }
}
