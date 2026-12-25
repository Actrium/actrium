package io.actrium.app.renderer

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ImeTextSyncTest {
    @Test
    fun identicalTextNeedsNoReplacement() {
        assertNull(ImeTextSync.replacement("hello", "hello"))
        assertNull(ImeTextSync.replacement("", ""))
    }

    @Test
    fun aTypedCharacterInsertsAtTheEnd() {
        assertEquals(
            ImeTextReplacement(start = 2, currentEnd = 2, incomingEnd = 3),
            ImeTextSync.replacement("he", "hel"),
        )
    }

    @Test
    fun aBackspaceRemovesTheTailCharacter() {
        assertEquals(
            ImeTextReplacement(start = 2, currentEnd = 3, incomingEnd = 2),
            ImeTextSync.replacement("hel", "he"),
        )
    }

    @Test
    fun aReplacedMiddleKeepsTheSharedEnds() {
        assertEquals(
            ImeTextReplacement(start = 3, currentEnd = 4, incomingEnd = 5),
            ImeTextSync.replacement("abcXdef", "abcYYdef"),
        )
    }

    @Test
    fun textChangesEntirelyReplacesTheWholeField() {
        assertEquals(
            ImeTextReplacement(start = 0, currentEnd = 3, incomingEnd = 4),
            ImeTextSync.replacement("abc", "wxyz"),
        )
    }

    @Test
    fun compositionCommitCanReplaceTheLatinCompositionWithOneCharacter() {
        // Pinyin composition rewrites the Latin composition ("ni") into one
        // committed character; the replacement covers both input chars.
        assertEquals(
            ImeTextReplacement(start = 0, currentEnd = 2, incomingEnd = 1),
            ImeTextSync.replacement("ni", "N"),
        )
    }
}
