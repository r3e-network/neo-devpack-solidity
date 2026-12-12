// Run isolated deployments of unmodified sources from the verified npm cache.
// This tests the Neo application engine, without transaction admission or consensus.
using System.Diagnostics;
using Neo;
using Neo.Extensions;
using Neo.SmartContract.Testing;
using Neo.VM;

if (args.Length != 2)
    throw new ArgumentException("Expected paths to neo-solc and the verified dependency cache.");

var compiler = Path.GetFullPath(args[0]);
var modules = Path.GetFullPath(Path.Combine(args[1], "node_modules"));
var includes = new[] { modules, Path.Combine(modules, "@uniswap/v4-core/lib"),
    Path.Combine(modules, "@uniswap/v4-periphery/lib") };
const string address = "aaaaaaaaaaaaaaaaaaaa"; // Exactly 20 bytes when decoded from JSON.
const string chainlink = "@chainlink/contracts/src/v0.8/";

Check("@uniswap/v4-core/src/PoolManager.sol", [address], "owner", address);
Check(chainlink + "vrf/dev/VRFCoordinatorV2_5.sol", [address], "MAX_NUM_WORDS", 500);
Check(chainlink + "functions/v1_0_0/FunctionsCoordinator.sol",
    [address, Enumerable.Repeat<object>(1, 12).ToArray(), address, address],
    "typeAndVersion", "Functions Coordinator v1.0.0");
Check(chainlink + "functions/v1_3_0/FunctionsCoordinator.sol",
    [address, Enumerable.Repeat<object>(1, 12).ToArray(), address, address],
    "typeAndVersion", "Functions Coordinator v1.3.0");
Check(chainlink + "functions/v1_3_0_zksync/ZKSyncFunctionsRouter.sol",
    [address, new object[] { 10, 7, "abcd", 1, new object[] { 100000, 200000 }, 1, 1 }],
    "getAdminFee", 7);

void Check(string source, object[] data, string method, object expected)
{
    var temp = Directory.CreateTempSubdirectory("neo-solc-");
    try
    {
        Run(temp.FullName, source, data, method, expected);
    }
    finally
    {
        temp.Delete(recursive: true);
    }
}

void Run(string directory, string source, object[] data, string method, object expected)
{
    var name = Path.GetFileNameWithoutExtension(source);
    var prefix = Path.Combine(directory, name);
    var start = new ProcessStartInfo(compiler) { UseShellExecute = false };
    start.ArgumentList.Add(Path.Combine(modules, source));
    foreach (var path in includes)
    {
        start.ArgumentList.Add("-I");
        start.ArgumentList.Add(path);
    }
    foreach (var arg in new[] { "--callt", "--contract", name, "--nef-source", name + ".sol", "-O2", "-o", prefix })
        start.ArgumentList.Add(arg);
    using var process = Process.Start(start) ?? throw new InvalidOperationException(compiler);
    process.WaitForExit();
    if (process.ExitCode != 0) throw new InvalidOperationException($"Failed to compile {name}");

    var nef = File.ReadAllBytes(prefix + ".nef");
    var manifest = File.ReadAllText(prefix + ".manifest.json");
    foreach (var native in new[] { false, true })
    {
        var engine = new TestEngine(true) { Fee = 1_000_000_000_000 };
        var hash = engine.GetDeployHash(nef, manifest);
        object payload = native ? data : System.Text.Json.JsonSerializer.Serialize(data);
        engine.Deploy<Probe>(nef, manifest, payload);
        Neo.VM.Types.StackItem Read(string operation)
        {
            using var script = new ScriptBuilder();
            script.EmitDynamicCall(hash, operation);
            return engine.Execute(script.ToArray());
        }
        var item = Read(method);
        bool matched = expected is int n ? item.GetInteger() == n : item.GetString() == (string)expected;
        if (!matched) throw new InvalidOperationException($"{name}.{method} returned {item}, expected {expected}");
        if (name == "ZKSyncFunctionsRouter")
        {
            var config = (Neo.VM.Types.Array)Read("getConfig");
            var limits = (Neo.VM.Types.Array)config[4];
            if (limits.Count != 2 || limits[0].GetInteger() != 100000 || limits[1].GetInteger() != 200000)
                throw new InvalidOperationException("Callback gas limits did not survive deployment");
        }
        Console.WriteLine($"PASS {source} {method} = {item} ({nef.Length} bytes, {(native ? "Array" : "JSON")})");
    }
}

public abstract class Probe(SmartContractInitialize init) : SmartContract(init) { }
