package dev.hird.android.core

/** Non-trickle offer assembly, owned by the peer thread. Only actual native ICE candidates
 * are used; the callbacks can arrive independently of the local-description snapshot. */
internal class CallOfferGathering {
    private data class Candidate(val mid: String?, val index: Int, val line: String)
    private val candidates = linkedSetOf<Candidate>()
    var descriptionSet = false
    var complete = false
    val candidateCount get() = candidates.size

    fun add(mid: String?, index: Int, sdp: String) {
        val line = "a=" + sdp.removePrefix("a=").trimEnd()
        if (line.startsWith("a=candidate:") && '\n' !in line && '\r' !in line)
            candidates.add(Candidate(mid, index, line))
    }

    fun remove(mid: String?, index: Int, sdp: String) {
        candidates.remove(Candidate(mid, index, "a=" + sdp.removePrefix("a=").trimEnd()))
    }

    fun offer(description: String?, deadline: Boolean): String? {
        if (!descriptionSet || (!complete && !deadline) || description == null) return null
        val lines = description.lineSequence().toMutableList()
        for (candidate in candidates) {
            val starts = lines.indices.filter { lines[it].startsWith("m=") }
            val start = starts.getOrNull(candidate.index) ?: continue
            val end = starts.getOrNull(candidate.index + 1) ?: lines.size
            val section = lines.subList(start, end)
            if (candidate.mid != null && section.none { it == "a=mid:${candidate.mid}" }) continue
            if (candidate.line in section) continue
            val insert = (start until end).firstOrNull { lines[it] == "a=end-of-candidates" || lines[it].isEmpty() } ?: end
            lines.add(insert, candidate.line)
        }
        val sdp = lines.joinToString("\r\n")
        // COMPLETE can race the candidate callback. Keep the bounded deadline alive if empty.
        return sdp.takeIf { deadline || CallSdp.candidates(it) > 0 }
    }
}
