// A screen reader's view of the form app (ci/probe/src/bin/form.rs) on
// Windows, through .NET's UI Automation client (System.Windows.Automation),
// for ci/windows.ps1. Windows PowerShell compiles it, so it keeps to C# 5.
// Each check adds a line, "ok" or "FAIL", to Lines; Run returns how many
// failed.

using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Automation.Text;

public static class WispUia
{
    public static List<string> Lines = new List<string>();
    static int failed;
    static int done;
    static List<string> events = new List<string>();

    static void Check(string name, bool ok, string detail)
    {
        done++;
        if (ok) {
            Lines.Add("ok   " + name);
        } else {
            failed++;
            Lines.Add("FAIL " + name + " (" + detail + ")");
        }
    }

    /// Whether `f` throws, and what.
    static string Refused(Action f)
    {
        try {
            f();
            return null;
        } catch (Exception e) {
            return e.GetType().Name;
        }
    }

    static string Describe(AutomationElement e)
    {
        if (e == null) return "nothing";
        var c = e.Current;
        var s = c.ControlType.ProgrammaticName.Replace("ControlType.", "") + " name=\"" + c.Name + "\"";
        if (c.HelpText != "") s += " help=\"" + c.HelpText + "\"";
        if (!c.IsEnabled) s += " disabled";
        if (c.IsKeyboardFocusable) s += " focusable";
        if (c.IsPassword) s += " password";
        s += " framework=" + c.FrameworkId;
        foreach (var p in e.GetSupportedPatterns()) s += " " + p.ProgrammaticName.Replace("PatternIdentifiers.Pattern", "");
        return s;
    }

    /// The first of wisp's elements under the window that matches, not
    /// the title bar's (which has a Close button too).
    static AutomationElement Find(AutomationElement win, ControlType type, Func<AutomationElement, bool> pick)
    {
        var mine = new AndCondition(new PropertyCondition(AutomationElement.ControlTypeProperty, type), new PropertyCondition(AutomationElement.FrameworkIdProperty, "wisp"));
        foreach (AutomationElement e in win.FindAll(TreeScope.Descendants, mine)) {
            if (pick(e)) return e;
        }
        return null;
    }

    /// Wait up to 3 s for `f` to hold.
    static bool Soon(Func<bool> f)
    {
        for (int i = 0; i < 30; i++) {
            try {
                if (f()) return true;
            } catch (ElementNotAvailableException) {
            }
            Thread.Sleep(100);
        }
        return false;
    }

    static object Pattern(AutomationElement e, AutomationPattern p)
    {
        object o;
        return e != null && e.TryGetCurrentPattern(p, out o) ? o : null;
    }

    [DllImport("user32.dll")]
    static extern uint SendInput(uint count, INPUT[] inputs, int size);

    [DllImport("user32.dll")]
    static extern bool SetForegroundWindow(IntPtr hwnd);

    [DllImport("user32.dll")]
    static extern IntPtr GetForegroundWindow();

    [StructLayout(LayoutKind.Sequential)]
    struct KEYBDINPUT
    {
        public ushort vk;
        public ushort scan;
        public uint flags;
        public uint time;
        public IntPtr extra;
    }

    // INPUT with its union sized for MOUSEINPUT, the largest member.
    [StructLayout(LayoutKind.Explicit, Size = 40)]
    struct INPUT
    {
        [FieldOffset(0)] public uint type;
        [FieldOffset(8)] public KEYBDINPUT ki;
    }

    const uint KEYBOARD = 1, UNICODE = 4, KEYUP = 2;
    const ushort ALT = 0x12;

    /// Bring a window to the front, where typed keys go. Windows lets a
    /// process that just had input do so, hence the Alt press first.
    static bool Front(IntPtr hwnd)
    {
        var down = new INPUT { type = KEYBOARD, ki = new KEYBDINPUT { vk = ALT } };
        var up = new INPUT { type = KEYBOARD, ki = new KEYBDINPUT { vk = ALT, flags = KEYUP } };
        SendInput(2, new[] { down, up }, Marshal.SizeOf(typeof(INPUT)));
        SetForegroundWindow(hwnd);
        return Soon(() => GetForegroundWindow() == hwnd);
    }

    /// Type `s` into the focused window, as characters.
    static uint Type(string s)
    {
        uint sent = 0;
        foreach (char ch in s) {
            var down = new INPUT { type = KEYBOARD, ki = new KEYBDINPUT { scan = ch, flags = UNICODE } };
            var up = new INPUT { type = KEYBOARD, ki = new KEYBDINPUT { scan = ch, flags = UNICODE | KEYUP } };
            sent += SendInput(2, new[] { down, up }, Marshal.SizeOf(typeof(INPUT)));
            Thread.Sleep(50);
        }
        return sent;
    }

    public static int Run(int pid)
    {
        // The app's window.
        AutomationElement win = null;
        var mine = new PropertyCondition(AutomationElement.ProcessIdProperty, pid);
        Soon(() => (win = AutomationElement.RootElement.FindFirst(TreeScope.Children, mine)) != null);
        Check("the app's window is found", win != null, "no window for process " + pid);
        if (win == null) return failed;
        Check("window title", win.Current.Name == "Form", win.Current.Name);

        // Its tree, once the app has sent it.
        Soon(() => Find(win, ControlType.Button, e => e.Current.Name == "Add (0)") != null);
        foreach (AutomationElement e in win.FindAll(TreeScope.Descendants, Condition.TrueCondition)) {
            Lines.Add("node " + Describe(e));
        }

        var heading = Find(win, ControlType.Text, e => e.Current.Name == "Settings");
        Check("heading is text", heading != null, "missing");
        var add = Find(win, ControlType.Button, e => e.Current.Name == "Add (0)");
        Check("button named by its text", add != null, "missing");
        var check = Find(win, ControlType.CheckBox, e => e.Current.Name == "Notify me");
        var toggle = (TogglePattern)Pattern(check, TogglePattern.Pattern);
        Check("check box, off", toggle != null && toggle.Current.ToggleState == ToggleState.Off, "missing or not toggleable");
        var slider = Find(win, ControlType.Slider, e => true);
        var range = (RangeValuePattern)Pattern(slider, RangeValuePattern.Pattern);
        Check("slider with its range", range != null && range.Current.Minimum == 0 && range.Current.Maximum == 10 && !range.Current.IsReadOnly, range == null ? "missing" : range.Current.Minimum + ".." + range.Current.Maximum);
        var name = Find(win, ControlType.Edit, e => e.Current.HelpText == "Your name");
        var value = (ValuePattern)Pattern(name, ValuePattern.Pattern);
        Check("text field with its placeholder as help text", value != null && !value.Current.IsReadOnly, name == null ? "missing" : "no editable value");
        var secret = Find(win, ControlType.Edit, e => e.Current.IsPassword);
        Check("password field", secret != null, "missing");
        Check("icon button named by its label", Find(win, ControlType.Button, e => e.Current.Name == "Delete item") != null, "missing");
        var close = Find(win, ControlType.Button, e => e.Current.Name == "Close");
        Check("icon-only button named by its icon, disabled", close != null && !close.Current.IsEnabled, close == null ? "missing" : "enabled");
        var progress = (RangeValuePattern)Pattern(Find(win, ControlType.ProgressBar, e => true), RangeValuePattern.Pattern);
        Check("progress, read-only", progress != null && progress.Current.IsReadOnly && Math.Abs(progress.Current.Value - 0.25) < 1e-6, progress == null ? "missing" : progress.Current.Value.ToString());
        Check("a top-level node's parent is the window", add != null && TreeWalker.RawViewWalker.GetParent(add) == win, "another parent");
        if (add == null || toggle == null || range == null || value == null || secret == null) return failed;

        // Events, as a screen reader would follow them.
        AutomationPropertyChangedEventHandler changed = (s, a) => { lock (events) events.Add("property " + a.Property.ProgrammaticName + " " + a.NewValue); };
        Automation.AddAutomationPropertyChangedEventHandler(win, TreeScope.Descendants, changed, AutomationElement.NameProperty, TogglePattern.ToggleStateProperty, RangeValuePattern.ValueProperty, ValuePattern.ValueProperty);
        AutomationFocusChangedEventHandler focused = (s, a) => {
            var e = s as AutomationElement;
            string what = "?";
            try { what = e.Current.ControlType.ProgrammaticName + " " + e.Current.HelpText; } catch (ElementNotAvailableException) { }
            lock (events) events.Add("focus " + what);
        };
        Automation.AddAutomationFocusChangedEventHandler(focused);
        Func<string, bool> heard = want => Soon(() => { lock (events) return events.Exists(x => x.Contains(want)); });

        // Actions.
        ((InvokePattern)Pattern(add, InvokePattern.Pattern)).Invoke();
        Check("invoke the button", Soon(() => add.Current.Name == "Add (1)"), add.Current.Name);
        Check("its name change is an event", heard("AutomationElementIdentifiers.NameProperty Add (1)"), "not heard");
        toggle.Toggle();
        Check("toggle the check box", Soon(() => toggle.Current.ToggleState == ToggleState.On), toggle.Current.ToggleState.ToString());
        // The new state arrives as its number: On is 1.
        Check("its state change is an event", heard("ToggleStateProperty 1"), "not heard");
        range.SetValue(6.6);
        Check("set the slider; it snaps to its step", Soon(() => range.Current.Value == 7), range.Current.Value.ToString());
        Check("its value change is an event", heard("RangeValuePatternIdentifiers.ValueProperty 7"), "not heard");
        var refused = Refused(() => range.SetValue(11));
        Check("a value out of range is refused", refused != null, "accepted");
        Lines.Add("note out-of-range value refused with " + refused);
        range.SetValue(8);
        Check("set the slider again", Soon(() => range.Current.Value == 8), range.Current.Value.ToString());

        // Typing into the focused field.
        var hwnd = new IntPtr(win.Current.NativeWindowHandle);
        Check("the window comes to the front", Front(hwnd), "the front window is " + GetForegroundWindow());
        name.SetFocus();
        Check("focus the text field", Soon(() => AutomationElement.FocusedElement == name), "focus is on " + Describe(AutomationElement.FocusedElement));
        Check("the focus change is an event", heard("ControlType.Edit Your name"), "not heard");
        Type("hello");
        Check("typed text is the field's value", Soon(() => value.Current.Value == "hello"), "\"" + value.Current.Value + "\"");
        var text = (TextPattern)Pattern(name, TextPattern.Pattern);
        Check("the text pattern reads it", text != null && text.DocumentRange.GetText(-1) == "hello", text == null ? "no text pattern" : text.DocumentRange.GetText(-1));
        if (text != null) {
            var sel = text.GetSelection();
            Check("the caret is at the end", sel.Length == 1 && sel[0].CompareEndpoints(TextPatternRangeEndpoint.Start, text.DocumentRange, TextPatternRangeEndpoint.End) == 0, sel.Length + " ranges");
            var word = text.DocumentRange.Clone();
            word.MoveEndpointByRange(TextPatternRangeEndpoint.End, word, TextPatternRangeEndpoint.Start);
            word.MoveEndpointByUnit(TextPatternRangeEndpoint.End, TextUnit.Character, 3);
            Check("a range of three characters", word.GetText(-1) == "hel", word.GetText(-1));
        }
        refused = Refused(() => value.SetValue("set"));
        Check("setting the value is refused", refused != null && value.Current.Value == "hello", "accepted");
        Lines.Add("note setting the value refused with " + refused);
        secret.SetFocus();
        Check("focus the password field", Soon(() => AutomationElement.FocusedElement == secret), "focus is on " + Describe(AutomationElement.FocusedElement));
        Type("pw");
        var hidden = (ValuePattern)Pattern(secret, ValuePattern.Pattern);
        Check("a password reads as bullets", hidden != null && Soon(() => hidden.Current.Value == "\u2022\u2022"), hidden == null ? "no value" : "\"" + hidden.Current.Value + "\"");

        // The element at a point.
        var r = check.Current.BoundingRectangle;
        var hit = AutomationElement.FromPoint(new Point(r.X + r.Width / 2, r.Y + r.Height / 2));
        Check("the element at a point", hit == check, "found " + Describe(hit));

        Automation.RemoveAllEventHandlers();
        lock (events) foreach (var e in events) Lines.Add("event " + e);
        return done == 0 ? 1 : failed;
    }
}
