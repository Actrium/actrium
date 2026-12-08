/*
 * QuickJS Sandbox Test Runner
 *
 * This minimal C++ runner:
 * 1. Creates a JSI Runtime using QuickJS
 * 2. Installs the sandbox module
 * 3. Runs the JavaScript test suite
 *
 * The actual tests are in sandbox_test.js - testing JS from JS,
 * which reflects the real usage scenario.
 */

#include "../src/QuickJSRuntimeFactory.h"
#include "../src/QuickJSSandboxJSI.h"
#include <fstream>
#include <iostream>
#include <sstream>

using namespace facebook;

std::string readFile(const std::string &path) {
  std::ifstream file(path);
  if (!file.is_open()) {
    throw std::runtime_error("Failed to open file: " + path);
  }
  std::stringstream buffer;
  buffer << file.rdbuf();
  return buffer.str();
}

// Install a minimal console.log for the host runtime
void installConsole(jsi::Runtime &runtime) {
  auto console = jsi::Object(runtime);

  auto log = jsi::Function::createFromHostFunction(
      runtime, jsi::PropNameID::forAscii(runtime, "log"), 1,
      [](jsi::Runtime &rt, const jsi::Value &, const jsi::Value *args,
         size_t count) -> jsi::Value {
        for (size_t i = 0; i < count; i++) {
          if (i > 0)
            std::cout << " ";
          if (args[i].isString()) {
            std::cout << args[i].asString(rt).utf8(rt);
          } else if (args[i].isNumber()) {
            std::cout << args[i].asNumber();
          } else if (args[i].isBool()) {
            std::cout << (args[i].getBool() ? "true" : "false");
          } else if (args[i].isNull()) {
            std::cout << "null";
          } else if (args[i].isUndefined()) {
            std::cout << "undefined";
          } else {
            std::cout << args[i].toString(rt).utf8(rt);
          }
        }
        std::cout << std::endl;
        return jsi::Value::undefined();
      });

  console.setProperty(runtime, "log", std::move(log));

  // Alias warn/error to log
  console.setProperty(runtime, "warn", console.getProperty(runtime, "log"));
  console.setProperty(runtime, "error", console.getProperty(runtime, "log"));

  runtime.global().setProperty(runtime, "console", std::move(console));
}

// Exercise real host Promises while C++ keeps the sandbox runtime/context
// alive. A JS-only second phase would let the first IIFE's locals be collected.
bool runHostPromiseTests(jsi::Runtime &runtime) {
  std::cout << "\n34. Deferred Host Promise settlement" << std::endl;
  bool passed = true;
  auto check = [&passed](bool condition, const char *name) {
    std::cout << "  " << (condition ? "✓ " : "✗ ") << name << std::endl;
    passed = passed && condition;
  };

  JSRuntime *nativeRuntime = JS_NewRuntime();
  if (!nativeRuntime) {
    check(false, "Native test runtime is available");
    return false;
  }
  auto interruptState = std::make_shared<quickjs_sandbox::InterruptState>();
  // The settle callbacks capture weak_from_this() on the context, so the
  // context must be shared_ptr-managed (as production contexts are); a
  // stack-allocated context leaves the weak_ptr expired and drops settlement.
  auto context = std::make_shared<quickjs_sandbox::QuickJSSandboxContext>(
      runtime, nativeRuntime, 0, interruptState);

  auto asyncHostCall = jsi::Function::createFromHostFunction(
      runtime, jsi::PropNameID::forAscii(runtime, "asyncHostCall"), 0,
      [](jsi::Runtime &rt, const jsi::Value &, const jsi::Value *, size_t)
          -> jsi::Value {
        jsi::Object value(rt);
        value.setProperty(rt, "answer", 42);
        // Promise.resolve requires the Promise constructor as its receiver.
        jsi::Function ctor = rt.global().getPropertyAsFunction(rt, "Promise");
        return ctor.getPropertyAsFunction(rt, "resolve")
            .callWithThis(rt, ctor, std::move(value));
      });
  auto asyncHostReject = jsi::Function::createFromHostFunction(
      runtime, jsi::PropNameID::forAscii(runtime, "asyncHostReject"), 0,
      [](jsi::Runtime &rt, const jsi::Value &, const jsi::Value *, size_t)
          -> jsi::Value {
        jsi::Object error = rt.global()
                                .getPropertyAsFunction(rt, "TypeError")
                                .callAsConstructor(rt, "async-host-boom")
                                .asObject(rt);
        error.setProperty(rt, "code", "E_ASYNC");
        // Promise.reject requires the Promise constructor as its receiver.
        jsi::Function ctor = rt.global().getPropertyAsFunction(rt, "Promise");
        return ctor.getPropertyAsFunction(rt, "reject")
            .callWithThis(rt, ctor, std::move(error));
      });
  context->inject(runtime, "asyncHostCall",
                  jsi::Value(std::move(asyncHostCall)));
  context->inject(runtime, "asyncHostReject",
                  jsi::Value(std::move(asyncHostReject)));

  context->eval(
      runtime,
      "globalThis.asyncHostResult = null; globalThis.asyncHostError = null;"
      "globalThis.asyncHostPromise = asyncHostCall();"
      "asyncHostPromise.then(function(v) { asyncHostResult = v; });"
      "asyncHostReject().catch(function(e) { asyncHostError = e; });");
  check(context->eval(runtime, "asyncHostPromise instanceof Promise").getBool(),
        "Host function returns a real Guest Promise");

  // A fresh host evaluation returns control to the runtime, which drains the
  // queued host Promise reactions and invokes the native settlement proxies.
  auto drainBuffer = std::make_shared<jsi::StringBuffer>("0");
  runtime.evaluateJavaScript(drainBuffer, "host_promise_drain.js");

  check(context->eval(runtime, "asyncHostResult ? asyncHostResult.answer : null")
            .getNumber() == 42,
        "Async Host fulfillment drains Guest Promise reactions");
  check(context->eval(runtime, "asyncHostError instanceof TypeError").getBool(),
        "Async Host rejection preserves its Error subtype");
  check(context->eval(runtime, "asyncHostError ? asyncHostError.message : null")
            .getString(runtime)
            .utf8(runtime) == "async-host-boom",
        "Async Host rejection preserves its message");
  check(context->eval(runtime, "asyncHostError ? asyncHostError.code : null")
            .getString(runtime)
            .utf8(runtime) == "E_ASYNC",
        "Async Host rejection preserves custom fields");

  context->dispose();
  JS_FreeRuntime(nativeRuntime);
  return passed;
}

int main(int argc, const char *argv[]) {
  (void)argc;
  (void)argv;

  std::cout << "==========================================" << std::endl;
  std::cout << "QuickJS Sandbox Test Runner" << std::endl;
  std::cout << "(Using QuickJS Runtime)" << std::endl;
  std::cout << "==========================================" << std::endl;

  try {
    // 1. Create the host JSI runtime using QuickJS factory
    auto runtime = qjs::createQuickJSRuntime("");

    // 2. Install console for output
    installConsole(*runtime);

    // 3. Install the sandbox module onto the runtime
    quickjs_sandbox::QuickJSSandboxModule::install(*runtime);

    // Run native-driven async assertions before the larger JS suite so its
    // short-lived HostObjects cannot be finalized by this test's allocations.
    bool promisesPassed = runHostPromiseTests(*runtime);

    // 4. Find and load the JavaScript test file
    std::vector<std::string> searchPaths = {
        "test/sandbox_test.js", "./test/sandbox_test.js",
        "../test/sandbox_test.js", "sandbox_test.js"};

    std::string testCode;
    bool found = false;

    for (const auto &path : searchPaths) {
      try {
        testCode = readFile(path);
        found = true;
        std::cout << "Loaded test file: " << path << std::endl;
        break;
      } catch (...) {
        // Try next path
      }
    }

    if (!found) {
      std::cerr << "Error: Could not find sandbox_test.js" << std::endl;
      return 1;
    }

    // 5. Run the JavaScript tests
    auto buffer = std::make_shared<jsi::StringBuffer>(testCode);
    jsi::Value result = runtime->evaluateJavaScript(buffer, "sandbox_test.js");

    // 6. Check both the synchronous suite and native async assertions.
    bool testsPassed = result.isBool() && result.getBool();
    return testsPassed && promisesPassed ? 0 : 1;

  } catch (const jsi::JSError &e) {
    std::cerr << "JavaScript Error: " << e.getMessage() << std::endl;
    std::cerr << "Stack: " << e.getStack() << std::endl;
    return 1;
  } catch (const std::exception &e) {
    std::cerr << "Error: " << e.what() << std::endl;
    return 1;
  }

  return 0;
}
