// Writes Kodinn CLI's providers and Free Router keys as one line of JSON, for `stabia import-kodinn`:
//
//     dotnet run --project tools/kodinn-export | stabia import-kodinn
//
// The line holds the keys in clear, so it is only written to a pipe, never to the screen.
using System.Text.Json;
using System.Text.Json.Nodes;
using Kodinn.FreeRouter;
using KodinnCli.Core.Config;
using KodinnCli.Core.Storage;

if (!Console.IsOutputRedirected)
{
    Console.Error.WriteLine("Pipe this into: stabia import-kodinn");
    return 1;
}

var home = AppPaths.DefaultDir();
var settings = LiteDbSettingsStore.Load(home) is { } text ? JsonNode.Parse(text) : new JsonObject();

var keys = new JsonArray();
var router = Path.Combine(home, "freerouter");
if (Directory.Exists(router))
{
    using var runtime = FreeRouterRuntime.OpenOrRecover(router);
    foreach (var key in runtime.Engine.Keys.List())
        keys.Add(JsonSerializer.SerializeToNode(key));
}

var export = new JsonObject { ["kodinn"] = new JsonObject { ["settings"] = settings, ["freeRouterKeys"] = keys } };
Console.WriteLine(export.ToJsonString());
return 0;
