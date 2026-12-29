package sbtbiswas.AidenOnTheGo.features.demo

import java.time.Instant

internal class AidenDemoWorld(
    val scenario: AidenDemoScenario,
    val now: Instant
) {
    val fixtures: Map<String, AidenDemoFixtures> =
        scenario.machines.associate { spec -> spec.instanceId to AidenDemoFixtures(spec, scenario, now) }

    val defaultFixture: AidenDemoFixtures? get() = scenario.machines.firstOrNull()?.let { fixtures[it.instanceId] }

    fun fixtureForHost(host: String): AidenDemoFixtures? {
        if (!host.startsWith("demo-") || !host.endsWith(".aiden.local")) return null
        val instanceId = host.removePrefix("demo-").removeSuffix(".aiden.local")
        return fixtures[instanceId]
    }
}
