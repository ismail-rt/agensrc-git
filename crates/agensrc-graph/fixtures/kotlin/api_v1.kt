package com.example.app

import kotlinx.coroutines.flow.Flow
import androidx.compose.runtime.Composable

interface Repo {
    suspend fun load(id: Int): String?
    fun clear()
}

@Entity(tableName = "users")
data class User(val id: Int, @SerialName("user_name") val name: String? = null) : Repo {
    companion object {
        const val TABLE = "users"
    }
    fun greet(name: String = "x"): String = name
    fun find(id: Int): User? = null
    private fun hidden() {}
}

class Service(private val repo: Repo) : Repo, Closeable {
    fun fetch(limit: Int): List<String> = emptyList()
    suspend fun sync(): Boolean = true
    fun observe(): Flow<Int> = TODO()
}

object Registry {
    fun all(): List<String> = emptyList()
}
enum class Color { RED, GREEN }
typealias Handler = (Int) -> Unit
fun String.shout(): String = this
fun legacyName(x: Int): Int = x
fun removedFn() {}

@Composable
fun Screen(vm: ViewModel) {}
