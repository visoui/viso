using System;

namespace App
{
    /// <summary>A record.</summary>
    public record Point(int X, int Y);

    [Serializable]
    public class Program
    {
        #region Main
        static async Task Main(string[] args)
        {
            var p = new Point(1, 2);
            string s = "hello\n";
            char c = 'x';
            await Task.Delay(10);
            Console.WriteLine($"{p.X} {s}");
        }
        #endregion
    }
}
