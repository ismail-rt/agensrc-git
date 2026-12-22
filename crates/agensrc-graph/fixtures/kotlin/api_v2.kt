package com.example.app

import kotlinx.coroutines.flow.Flow
import androidx.compose.runtime.Composable

interface Repo {
    suspend fun load(id: Int): String?
    fun clear()
    fun refresh()
}

@Entity(tableName = "users")
data class User(val id: Long, @SerialName("username") val name: String? = null, val email: String) : Repo {
    companion object {
        const val TABLE = "users"
    }
    fun greet(name: String = "y"): String = name
    fun find(id: Long): User? = null
    private fun hidden() {}
}

class Service(private val repo: Repo) : Repo {
    fun fetch(limit: Int): List<String> = emptyList()
    fun sync(): Boolean = true
    fun observe(): Flow<Int> = TODO()
}

object Registry {
    private fun all(): List<String> = emptyList()
}
enum class Color { RED, GREEN }
typealias Handler = (Int) -> Unit
fun String.shout(): String = this
fun modernName(x: Int): Int = x

@Composable
fun Screen(vm: ViewModel) {}
