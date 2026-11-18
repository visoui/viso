package demo

import kotlin.math.sqrt

/** A data class. */
data class User(val name: String, val age: Int = 0)

@JvmStatic
fun greet(user: User): String {
    val raw = """
        multi ${user.name}
    """
    val c = 'k'
    return "Hello, $name! You are ${user.age + 1}."
}

object Registry {
    private val users = mutableListOf<User>()
    fun `odd name`() = users.size * 2L
}
